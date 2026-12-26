//! The Win32 calls the driver makes outside WDF: events, sockets and the wait those
//! feed.
//!
//! `wdk-sys` does not expose `kernel32` or `ws2_32` for a UMDF driver build, so the
//! raw signatures live here — the crate that holds every `unsafe` the port cannot
//! avoid (PLAN.md R2). The M1 spike proved `#[link(name = "ws2_32")]` works inside
//! `WUDFHost.exe` with `+crt-static` and that the packaged DLL imports no
//! `VCRUNTIME140.dll` (`docs/rust-conversion/04-spike-findings.md` §6), so this is
//! the spike's declaration set promoted to the real layer rather than a new
//! mechanism.
//!
//! Deliberately *not* RAII guards for the handles the device owns: the handles live
//! inside the device context, whose memory is freed by the framework when the device
//! object is deleted, so a `Drop` implementation would never run and would suggest a
//! guarantee that does not exist. `EvtDeviceCleanup` closes them explicitly, as the
//! C++ does. The one exception is [`AddrInfoList`], which wraps a `getaddrinfo`
//! result created and freed inside one call.
//!
//! The Winsock rules the read path depends on, all measured by the spike:
//!
//! * `WSAEventSelect` makes the socket non-blocking and keeps it that way — a `recv`
//!   that finds no data returns `WSAEWOULDBLOCK`, so the read path waits for
//!   `FD_READ` and retries;
//! * WSA events are **manual-reset** and `WSAWaitForMultipleEvents` reports the lowest
//!   signalled index, so every event must be reset before it is handled —
//!   `WSAEnumNetworkEvents` for a socket event (it clears the event *and* the recorded
//!   network events), `WSAResetEvent` for the plain wake events;
//! * a socket that has seen `FD_CLOSE` keeps its event signalled, so the read path
//!   closes the socket there.

use core::ffi::{c_char, c_int, c_void};

use wdk_sys::{BOOL, HANDLE};

// ---------------------------------------------------------------------------
// kernel32
// ---------------------------------------------------------------------------

/// `CreateEventW` with no security attributes and no name.
///
/// # Safety
/// The returned handle must be closed with [`close_handle`] exactly once.
pub unsafe fn create_event(manual_reset: bool) -> Option<HANDLE> {
    // SAFETY: null attributes and a null name are the documented "anonymous,
    // default-security" form.
    let handle = unsafe {
        CreateEventW(
            core::ptr::null(),
            BOOL::from(manual_reset),
            BOOL::from(false),
            core::ptr::null(),
        )
    };
    (!handle.is_null()).then_some(handle)
}

/// `SetEvent`.
///
/// # Safety
/// `event` must be a live event handle created by [`create_event`].
pub unsafe fn set_event(event: HANDLE) -> bool {
    // SAFETY: the caller guarantees a live event handle.
    unsafe { SetEvent(event) != 0 }
}

/// `ResetEvent`.
///
/// The counterpart of [`set_event`], and the one the read path needs before a thread is
/// created: a manual-reset terminate latch stays signalled after the teardown that set it
/// until someone clears it.
///
/// # Safety
/// `event` must be a live event handle created by [`create_event`].
pub unsafe fn reset_event(event: HANDLE) -> bool {
    // SAFETY: the caller guarantees a live event handle.
    unsafe { ResetEvent(event) != 0 }
}

/// `CloseHandle`.
///
/// # Safety
/// `handle` must be a live handle this driver owns, and it must not be used again.
pub unsafe fn close_handle(handle: HANDLE) -> bool {
    // SAFETY: the caller guarantees ownership and that it is closed once.
    unsafe { CloseHandle(handle) != 0 }
}

/// `CreateFileW(..., OPEN_ALWAYS, FILE_APPEND_DATA, ...)` + one `WriteFile` + `CloseHandle`.
///
/// The driver's only file I/O, and it exists for exactly one reason: `EvtDriverContextCleanup`
/// has to leave evidence that `WSACleanup` ran, and the channel the DoD names — a debug-trace
/// line — cannot be captured from a UMDF host on the DUT. Measured on w11test 2026-12-25: a
/// session-0 `OutputDebugStringA` listener (`scripts/dut-smoke/dbgcap.c`) attached for 300 s
/// across ten install/unload cycles recorded **zero** driver lines, while the same host ran the
/// same code. The line is still emitted (it reaches a kernel debugger / attached debugger), and
/// this function persists it where the harness can read it after the host process has exited.
///
/// `path_utf16` must be NUL-terminated. Appending via `FILE_APPEND_DATA` keeps concurrent
/// writers from overwriting each other.
///
/// # Safety
/// `path_utf16` must be a NUL-terminated UTF-16 string.
pub unsafe fn append_line(path_utf16: &[u16], line: &[u8]) -> Result<(), i32> {
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_ALWAYS: u32 = 4;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0080;

    // SAFETY: the caller guarantees a NUL-terminated UTF-16 path.
    let handle = unsafe {
        CreateFileW(
            path_utf16.as_ptr(),
            FILE_APPEND_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            core::ptr::null(),
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        )
    };
    if handle as usize == usize::MAX {
        return Err(last_error());
    }
    let mut written: u32 = 0;
    // SAFETY: `handle` is a live file handle opened for append; `line` is a valid buffer.
    let ok = unsafe {
        WriteFile(
            handle,
            line.as_ptr(),
            line.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        )
    };
    let error = if ok == 0 { last_error() } else { 0 };
    // SAFETY: `handle` was created above and is closed exactly once, here.
    unsafe { CloseHandle(handle) };
    if error == 0 { Ok(()) } else { Err(error) }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        event_attributes: *const c_void,
        manual_reset: BOOL,
        initial_state: BOOL,
        name: *const u16,
    ) -> HANDLE;
    fn SetEvent(event: HANDLE) -> BOOL;
    fn ResetEvent(event: HANDLE) -> BOOL;
    fn CloseHandle(object: HANDLE) -> BOOL;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        attributes: u32,
        template: HANDLE,
    ) -> HANDLE;
    fn WriteFile(
        file: HANDLE,
        buffer: *const u8,
        length: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> BOOL;
}

// ---------------------------------------------------------------------------
// ws2_32 — types and constants
// ---------------------------------------------------------------------------

/// `SOCKET`: an unsigned pointer-sized handle, `INVALID_SOCKET` when broken.
pub type Socket = usize;
/// `INVALID_SOCKET` — `(SOCKET)(~0)`, not 0 and not null.
pub const INVALID_SOCKET: Socket = usize::MAX;

/// `NO_ERROR`, the `WSAStartup`/`WSAGetLastError` success value.
pub const NO_ERROR: i32 = 0;
/// `WSAEWOULDBLOCK`: an event-selected socket has no data — expected, not an error.
pub const WSAEWOULDBLOCK: i32 = 10035;

pub const AF_INET: c_int = 2;
pub const SOCK_STREAM: c_int = 1;
pub const IPPROTO_TCP: c_int = 6;
pub const SD_BOTH: c_int = 2;
pub const TCP_NODELAY: c_int = 0x0001;

/// `FD_READ` — the only network event client mode selects.
pub const FD_READ: i32 = 0x0001;
/// `FD_ACCEPT` — the only network event service mode selects (M6).
pub const FD_ACCEPT: i32 = 0x0008;
/// `FD_CLOSE` — signalled even though client mode does not select it.
pub const FD_CLOSE: i32 = 0x0020;
/// `FD_MAX_EVENTS`: `WSANETWORKEVENTS.iErrorCode` is sized by it.
pub const FD_MAX_EVENTS: usize = 10;

/// `WSA_WAIT_EVENT_0` — a successful wait returns this plus the signalled index.
pub const WSA_WAIT_EVENT_0: u32 = 0;
/// `WSA_WAIT_TIMEOUT` — no handle was signalled within the timeout.
pub const WSA_WAIT_TIMEOUT: u32 = 258;
/// `WSA_WAIT_FAILED` — the wait itself broke (bad handle, broken object).
pub const WSA_WAIT_FAILED: u32 = 0xffff_ffff;
/// `INFINITE` — wait for ever (the value `WSA_WAIT_FAILED` also happens to hold).
pub const INFINITE_TIMEOUT: u32 = 0xffff_ffff;

/// `WSADATA` as laid out by the Windows SDK.
#[repr(C)]
pub struct WsaData {
    pub wVersion: u16,
    pub wHighVersion: u16,
    pub szDescription: [u8; 257],
    pub szSystemStatus: [u8; 129],
    pub iMaxSockets: u16,
    pub iMaxUdpDg: u16,
    pub lpVendorInfo: *mut c_char,
}

impl WsaData {
    #[must_use]
    pub fn zeroed() -> Self {
        // SAFETY: every field is an integer or a pointer, so the all-zero bit pattern
        // is a valid (if meaningless) instance, and `WSAStartup` overwrites it.
        unsafe { core::mem::zeroed() }
    }
}

/// `sockaddr_in`, which is also what an `AF_INET` `getaddrinfo` result points at.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SockaddrIn {
    pub sin_family: i16,
    pub sin_port: u16,
    pub sin_addr: u32,
    pub sin_zero: [u8; 8],
}

impl SockaddrIn {
    /// "Any address" (`INADDR_ANY`) on `port` — what a listener binds (M6).
    #[must_use]
    pub fn any(port: u16) -> Self {
        Self {
            sin_family: AF_INET as i16,
            sin_port: port.to_be(),
            sin_addr: 0,
            sin_zero: [0; 8],
        }
    }
}

/// `ADDRINFOA` — one node of a `getaddrinfo` result.
#[repr(C)]
pub struct AddrInfo {
    pub ai_flags: c_int,
    pub ai_family: c_int,
    pub ai_socktype: c_int,
    pub ai_protocol: c_int,
    pub ai_addrlen: usize,
    pub ai_canonname: *mut c_char,
    pub ai_addr: *mut c_char,
    pub ai_next: *mut AddrInfo,
}

impl AddrInfo {
    /// The `AF_INET` address this node carries, if any.
    #[must_use]
    pub fn sockaddr(&self) -> Option<&SockaddrIn> {
        if self.ai_family != AF_INET || self.ai_addr.is_null() {
            return None;
        }
        // SAFETY: for an `AF_INET` node `ai_addr` points at a `sockaddr_in` owned by the
        // result list, which the caller still holds.
        unsafe { self.ai_addr.cast::<SockaddrIn>().as_ref() }
    }

    /// The next node in the list.
    #[must_use]
    pub fn next(&self) -> Option<&AddrInfo> {
        if self.ai_next.is_null() {
            return None;
        }
        // SAFETY: `ai_next` is either null or a node of the same result list.
        unsafe { self.ai_next.as_ref() }
    }
}

/// A `getaddrinfo` result list, freed on drop.
///
/// The device's socket and event handles are closed by `EvtDeviceCleanup`; this one is
/// a call-local allocation, so a guard is the honest shape.
pub struct AddrInfoList(*mut AddrInfo);

impl AddrInfoList {
    /// The first node, or `None` for an empty result list.
    #[must_use]
    pub fn first(&self) -> Option<&AddrInfo> {
        if self.0.is_null() {
            return None;
        }
        // SAFETY: `getaddrinfo` returned this list and this guard owns it until drop.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for AddrInfoList {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from `getaddrinfo` and is freed exactly once.
            unsafe { freeaddrinfo(self.0) };
        }
    }
}

/// `WSANETWORKEVENTS` — what `WSAEnumNetworkEvents` reports for an event-select socket.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct WsaNetworkEvents {
    pub lNetworkEvents: i32,
    pub iErrorCode: [i32; FD_MAX_EVENTS],
}

// ---------------------------------------------------------------------------
// ws2_32 — calls
// ---------------------------------------------------------------------------

/// `WSAStartup(2.2)`. `Err(code)` is the Win32 error.
///
/// # Safety
/// Must run once per process before any other Winsock call; the driver calls it from
/// `DriverEntry`, as `ComPort/driver.cpp:37` does.
pub unsafe fn wsa_startup() -> Result<(), i32> {
    let mut data = WsaData::zeroed();
    // SAFETY: `data` is a live, zeroed `WSADATA`.
    let status = unsafe { WSAStartup(0x0202, &mut data) };
    if status == NO_ERROR {
        Ok(())
    } else {
        Err(status)
    }
}

/// `WSACleanup`. M6 owns calling it from the driver cleanup callback (fix #1).
///
/// # Safety
/// The caller must ensure no socket call follows it.
pub unsafe fn wsa_cleanup() -> i32 {
    // SAFETY: the caller's contract.
    unsafe { WSACleanup() }
}

/// `WSAGetLastError`.
#[must_use]
pub fn last_error() -> i32 {
    // SAFETY: no preconditions; it only reads this thread's error slot.
    unsafe { WSAGetLastError() }
}

/// `socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)`.
///
/// # Safety
/// `WSAStartup` must have succeeded.
pub unsafe fn socket_tcp() -> Result<Socket, i32> {
    // SAFETY: the caller's contract.
    let socket = unsafe { socket(AF_INET, SOCK_STREAM, IPPROTO_TCP) };
    if socket == INVALID_SOCKET {
        Err(last_error())
    } else {
        Ok(socket)
    }
}

/// `closesocket`, ignoring a failure that only means "already gone".
///
/// # Safety
/// `socket` must be a live socket this driver owns, and it is not used again.
pub unsafe fn close_socket(socket: Socket) {
    if socket != INVALID_SOCKET {
        // SAFETY: the caller's contract.
        unsafe { closesocket(socket) };
    }
}

/// `bind(AF_INET, INADDR_ANY, port)` — the listener half of service mode (`ConfigureService`,
/// `network.cpp:1168-1173`).
///
/// # Safety
/// `socket` must be live and not yet bound.
pub unsafe fn bind_any(socket: Socket, port: u16) -> Result<(), i32> {
    let address = SockaddrIn::any(port);
    // SAFETY: a live socket and a live `sockaddr_in` of the matching family.
    let status = unsafe {
        bind(
            socket,
            (&raw const address).cast::<c_char>(),
            core::mem::size_of::<SockaddrIn>() as c_int,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `listen(socket, backlog)`. The C++ listens with `2` (`network.cpp:1180`), which is also the
/// one-client-at-a-time rule: a second peer waits in the backlog, it is not served early.
///
/// # Safety
/// `socket` must be a live bound socket.
pub unsafe fn listen_socket(socket: Socket, backlog: c_int) -> Result<(), i32> {
    // SAFETY: the caller's contract.
    let status = unsafe { listen(socket, backlog) };
    if status == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `accept`, one connection. `Err` is the Win32 error the caller traces and ignores as the C++
/// does (`network.cpp:980-985`).
///
/// # Safety
/// `listener` must be a live listening socket.
pub unsafe fn accept_socket(listener: Socket) -> Result<Socket, i32> {
    // SAFETY: the caller's contract; a null address output is the documented "don't tell me
    // who" form.
    let accepted = unsafe { accept(listener, core::ptr::null_mut(), core::ptr::null_mut()) };
    if accepted == INVALID_SOCKET {
        Err(last_error())
    } else {
        Ok(accepted)
    }
}

/// `shutdown(SD_BOTH)`: what unblocks a thread stuck in `recv` at teardown
/// (spike §4.5). A failure is expected on an already-broken socket.
///
/// # Safety
/// `socket` must be live.
pub unsafe fn shutdown_both(socket: Socket) {
    if socket != INVALID_SOCKET {
        // SAFETY: the caller's contract.
        unsafe { shutdown(socket, SD_BOTH) };
    }
}

/// `setsockopt(IPPROTO_TCP, TCP_NODELAY, 1)`, as `ConnectClientSocket` sets it.
///
/// # Safety
/// `socket` must be live.
pub unsafe fn set_tcp_nodelay(socket: Socket) -> Result<(), i32> {
    let yes: c_int = 1;
    // SAFETY: `yes` is a live `int` and the length matches it.
    let status = unsafe {
        setsockopt(
            socket,
            IPPROTO_TCP,
            TCP_NODELAY,
            (&raw const yes).cast::<c_char>(),
            core::mem::size_of::<c_int>() as c_int,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `getaddrinfo` for an IPv4 TCP peer. `host` is the raw `char[256]` from
/// `HTS_VSP_CONFIG`: everything before the first NUL is used, as `getaddrinfo` would.
///
/// # Safety
/// `WSAStartup` must have succeeded.
pub unsafe fn resolve_ipv4(host: &[u8], port: u16) -> Result<AddrInfoList, i32> {
    // SAFETY: `AddrInfo` is plain-old-data; all-zero is the "no hints" starting point
    // and the three fields below are then set explicitly.
    let mut hints: AddrInfo = unsafe { core::mem::zeroed() };
    hints.ai_flags = 0;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;

    let host = match host.iter().position(|byte| *byte == 0) {
        Some(end) => &host[..end],
        None => host,
    };
    // `getaddrinfo` wants NUL-terminated strings: the host bound is the ABI's 256 bytes
    // and the service is five digits at most.
    let mut host_c: [c_char; 256] = [0; 256];
    let copied = host.len().min(host_c.len() - 1);
    for (slot, byte) in host_c.iter_mut().zip(host.iter()).take(copied) {
        *slot = *byte as c_char;
    }
    let mut service = [0 as c_char; 6];
    let mut value = port;
    let mut digits = [0u8; 5];
    let mut count = 0;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
        if value == 0 || count == digits.len() {
            break;
        }
    }
    for (slot, digit) in service.iter_mut().zip(digits[..count].iter().rev()) {
        *slot = *digit as c_char;
    }

    let mut result: *mut AddrInfo = core::ptr::null_mut();
    // SAFETY: both strings are live NUL-terminated locals, `hints` is initialised and
    // `result` starts null.
    let status = unsafe { getaddrinfo(host_c.as_ptr(), service.as_ptr(), &hints, &mut result) };
    if status != NO_ERROR {
        return Err(status);
    }
    Ok(AddrInfoList(result))
}

/// `connect` to each address `getaddrinfo` returned, in order — the C++ retries every
/// available address.
///
/// # Safety
/// `socket` must be live and newly created.
pub unsafe fn connect_any(socket: Socket, addresses: &AddrInfoList) -> Result<(), i32> {
    let mut node = addresses.first();
    let mut last = NO_ERROR;
    while let Some(info) = node {
        if let Some(address) = info.sockaddr() {
            // SAFETY: a live socket and a live `sockaddr_in` of the matching family.
            let status = unsafe {
                connect(
                    socket,
                    (address as *const SockaddrIn).cast::<c_char>(),
                    core::mem::size_of::<SockaddrIn>() as c_int,
                )
            };
            if status == NO_ERROR {
                return Ok(());
            }
            last = last_error();
        }
        node = info.next();
    }
    Err(last)
}

/// `recv` into `buffer`. `Ok(n)` with `n > 0` is data, `Ok(0)` is the peer closing, and
/// `Err(WSAEWOULDBLOCK)` is "no data yet" for an event-selected socket.
///
/// # Safety
/// `socket` must be live.
pub unsafe fn recv_into(socket: Socket, buffer: &mut [u8]) -> Result<usize, i32> {
    // SAFETY: the caller's contract; the slice's pointer and length describe one buffer.
    let result = unsafe {
        recv(
            socket,
            buffer.as_mut_ptr(),
            buffer.len().min(c_int::MAX as usize) as c_int,
            0,
        )
    };
    if result >= 0 {
        Ok(result as usize)
    } else {
        Err(last_error())
    }
}

/// `send`, one call. The caller loops until every byte is sent, as the C++ does.
///
/// # Safety
/// `socket` must be live.
pub unsafe fn send_some(socket: Socket, buffer: &[u8]) -> Result<usize, i32> {
    // SAFETY: the caller's contract; the slice's pointer and length describe one buffer.
    let result = unsafe {
        send(
            socket,
            buffer.as_ptr(),
            buffer.len().min(c_int::MAX as usize) as c_int,
            0,
        )
    };
    if result >= 0 {
        Ok(result as usize)
    } else {
        Err(last_error())
    }
}

/// `WSACreateEvent` — the manual-reset event `WSAEventSelect` reports into.
///
/// # Safety
/// `WSAStartup` must have succeeded, and the handle must be closed with
/// [`wsa_close_event`] exactly once.
pub unsafe fn wsa_create_event() -> Option<HANDLE> {
    // SAFETY: the caller's contract.
    let event = unsafe { WSACreateEvent() };
    (!event.is_null()).then_some(event)
}

/// `WSACloseEvent`.
///
/// # Safety
/// `event` must be a live WSA event this driver owns, and it is not used again.
pub unsafe fn wsa_close_event(event: HANDLE) {
    if !event.is_null() {
        // SAFETY: the caller's contract.
        unsafe { WSACloseEvent(event) };
    }
}

/// `WSAEventSelect` with `FD_READ` (client mode) or `0` to detach.
///
/// # Safety
/// `socket` and `event` must be live, and `event` the one the socket is associated with.
pub unsafe fn wsa_event_select(socket: Socket, event: HANDLE, mask: i32) -> Result<(), i32> {
    // SAFETY: the caller's contract.
    let status = unsafe { WSAEventSelect(socket, event, mask) };
    if status == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `WSAEnumNetworkEvents`: resets the event *and* reports what happened on the socket.
///
/// # Safety
/// `socket` must be event-selected on `event`, and both must be live.
pub unsafe fn wsa_enum_network_events(
    socket: Socket,
    event: HANDLE,
) -> Result<WsaNetworkEvents, i32> {
    let mut events = WsaNetworkEvents::default();
    // SAFETY: the caller's contract; `events` is a live local.
    let status = unsafe { WSAEnumNetworkEvents(socket, event, &mut events) };
    if status == 0 {
        Ok(events)
    } else {
        Err(last_error())
    }
}

/// `WSAResetEvent` — the manual-reset clear every plain wake event needs.
///
/// # Safety
/// `event` must be a live event handle.
pub unsafe fn wsa_reset_event(event: HANDLE) {
    // SAFETY: the caller's contract.
    unsafe { WSAResetEvent(event) };
}

/// `WSAWaitForMultipleEvents`, non-alertable, wait-any.
///
/// # Safety
/// Every handle in `events` must be live for the duration of the call, and the array
/// must hold no null handle — the wait rejects the whole array.
pub unsafe fn wsa_wait_for_events(events: &[HANDLE], timeout_ms: u32) -> u32 {
    // SAFETY: the caller's contract.
    unsafe {
        WSAWaitForMultipleEvents(
            events.len() as u32,
            events.as_ptr(),
            BOOL::from(false),
            timeout_ms,
            BOOL::from(false),
        )
    }
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut WsaData) -> c_int;
    fn WSACleanup() -> c_int;
    fn WSAGetLastError() -> c_int;
    fn socket(af: c_int, socket_type: c_int, protocol: c_int) -> Socket;
    fn bind(socket: Socket, name: *const c_char, name_length: c_int) -> c_int;
    fn listen(socket: Socket, backlog: c_int) -> c_int;
    fn accept(socket: Socket, address: *mut c_void, address_length: *mut c_int) -> Socket;
    fn connect(socket: Socket, name: *const c_char, name_length: c_int) -> c_int;
    fn recv(socket: Socket, buffer: *mut u8, length: c_int, flags: c_int) -> c_int;
    fn send(socket: Socket, buffer: *const u8, length: c_int, flags: c_int) -> c_int;
    fn shutdown(socket: Socket, how: c_int) -> c_int;
    fn closesocket(socket: Socket) -> c_int;
    fn setsockopt(
        socket: Socket,
        level: c_int,
        option: c_int,
        value: *const c_char,
        length: c_int,
    ) -> c_int;
    fn getaddrinfo(
        node: *const c_char,
        service: *const c_char,
        hints: *const AddrInfo,
        result: *mut *mut AddrInfo,
    ) -> c_int;
    fn freeaddrinfo(result: *mut AddrInfo);
    fn WSACreateEvent() -> HANDLE;
    fn WSACloseEvent(event: HANDLE) -> BOOL;
    fn WSAEventSelect(socket: Socket, event: HANDLE, mask: i32) -> c_int;
    fn WSAEnumNetworkEvents(
        socket: Socket,
        event: HANDLE,
        network_events: *mut WsaNetworkEvents,
    ) -> c_int;
    fn WSAResetEvent(event: HANDLE) -> BOOL;
    fn WSAWaitForMultipleEvents(
        count: u32,
        events: *const HANDLE,
        wait_all: BOOL,
        timeout_ms: u32,
        alertable: BOOL,
    ) -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_socket_handles_and_constants_are_the_sdk_values() {
        assert_eq!(INVALID_SOCKET, usize::MAX);
        assert_eq!(WSAEWOULDBLOCK, 10035);
        assert_eq!(FD_READ, 1);
        assert_eq!(FD_ACCEPT, 8);
        assert_eq!(FD_CLOSE, 0x20);
        assert_eq!(WSA_WAIT_TIMEOUT, 258);
        assert_eq!(WSA_WAIT_FAILED, u32::MAX);
        assert_eq!(TCP_NODELAY, 1);
        assert_eq!(SD_BOTH, 2);
    }

    #[test]
    fn a_sockaddr_in_is_sixteen_bytes_with_a_big_endian_port() {
        assert_eq!(core::mem::size_of::<SockaddrIn>(), 16);
        let address = SockaddrIn::any(8080);
        assert_eq!(address.sin_family, AF_INET as i16);
        // 8080 is 0x1F90, stored big-endian: 0x1f first.
        assert_eq!(address.sin_port.to_ne_bytes(), [0x1f, 0x90]);
    }

    #[test]
    fn the_sdk_structures_have_the_layouts_winsock_expects() {
        // Four ints, then size_t and two pointers: 16 + 4 padding + 8 + 8 + 8 = 48.
        assert_eq!(core::mem::size_of::<AddrInfo>(), 48);
        // `lNetworkEvents` plus `FD_MAX_EVENTS` error codes.
        assert_eq!(
            core::mem::size_of::<WsaNetworkEvents>(),
            4 + 4 * FD_MAX_EVENTS
        );
        // `WSADATA` on x64: 4 bytes of version, 257 + 129 bytes of text, two `WORD`s, then
        // `lpVendorInfo` aligned to 8 → 400 + 8 = 408. `WSAStartup` only writes inside it.
        assert_eq!(core::mem::size_of::<WsaData>(), 408);
    }
}
