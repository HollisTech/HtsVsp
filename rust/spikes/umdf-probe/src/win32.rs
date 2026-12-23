//! Minimal raw Win32/Winsock declarations for the M1 spike.
//!
//! The plan (`§4`) puts raw Winsock behind `htsvsp-wdf` in the real port, or
//! allows `windows-sys`. For the spike the declarations are hand-written here so
//! the dependency surface stays at the crates the plan pinned — the point of
//! M1 is to prove `#[link(name = "ws2_32")]` works inside a UMDF host linked
//! with `+crt-static`, not to design the wrapper.
#![allow(
    non_camel_case_types,
    non_snake_case,
    dead_code,
    clippy::upper_case_acronyms
)]

use core::ffi::{c_char, c_int, c_ulong, c_void};

pub type SOCKET = usize;
pub const INVALID_SOCKET: SOCKET = usize::MAX;
pub type HANDLE = *mut c_void;

pub const AF_INET: c_int = 2;
pub const SOCK_STREAM: c_int = 1;
pub const IPPROTO_TCP: c_int = 6;
pub const SOL_SOCKET: c_int = 0xffff;
pub const SO_RCVTIMEO: c_int = 0x1006;
pub const SD_BOTH: c_int = 2;

pub const WSA_WAIT_EVENT_0: u32 = 0;
pub const WSA_WAIT_TIMEOUT: u32 = 258;
pub const WSA_WAIT_FAILED: u32 = 0xffff_ffff;

/// `WSADATA` as laid out by the Windows SDK.
#[repr(C)]
pub struct WSADATA {
    pub wVersion: u16,
    pub wHighVersion: u16,
    pub szDescription: [u8; 257],
    pub szSystemStatus: [u8; 129],
    pub iMaxSockets: u16,
    pub iMaxUdpDg: u16,
    pub lpVendorInfo: *mut c_char,
}

#[repr(C)]
pub struct sockaddr_in {
    pub sin_family: i16,
    pub sin_port: u16,
    pub sin_addr: u32,
    pub sin_zero: [u8; 8],
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    pub fn WSAStartup(version: u16, data: *mut WSADATA) -> c_int;
    pub fn WSACleanup() -> c_int;
    pub fn WSAGetLastError() -> c_int;
    pub fn socket(af: c_int, ty: c_int, protocol: c_int) -> SOCKET;
    pub fn connect(s: SOCKET, name: *const sockaddr_in, namelen: c_int) -> c_int;
    pub fn recv(s: SOCKET, buf: *mut u8, len: c_int, flags: c_int) -> c_int;
    pub fn send(s: SOCKET, buf: *const u8, len: c_int, flags: c_int) -> c_int;
    pub fn shutdown(s: SOCKET, how: c_int) -> c_int;
    pub fn closesocket(s: SOCKET) -> c_int;
    pub fn setsockopt(
        s: SOCKET,
        level: c_int,
        optname: c_int,
        optval: *const c_char,
        optlen: c_int,
    ) -> c_int;
    pub fn WSACreateEvent() -> HANDLE;
    pub fn WSACloseEvent(event: HANDLE) -> i32;
    pub fn WSAEventSelect(s: SOCKET, event: HANDLE, mask: i32) -> c_int;
    pub fn WSAEnumNetworkEvents(
        s: SOCKET,
        event: HANDLE,
        network_events: *mut WSANETWORKEVENTS,
    ) -> c_int;
    pub fn WSAResetEvent(event: HANDLE) -> i32;
    pub fn ioctlsocket(s: SOCKET, cmd: c_int, argp: *mut c_ulong) -> c_int;
    pub fn WSAWaitForMultipleEvents(
        count: u32,
        events: *const HANDLE,
        wait_all: i32,
        timeout_ms: u32,
        alertable: i32,
    ) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn SetEvent(event: HANDLE) -> i32;
    pub fn CloseHandle(handle: HANDLE) -> i32;
}

pub const FD_READ: i32 = 0x01;
pub const FD_CLOSE: i32 = 0x20;
/// `FD_MAX_EVENTS`: `WSANETWORKEVENTS.iErrorCode` is sized by it.
pub const FD_MAX_EVENTS: usize = 10;
/// Returned by `WSAEnumNetworkEvents`; consuming it is what *resets* an
/// event-select event (the event is manual-reset).
#[repr(C)]
#[derive(Default)]
pub struct WSANETWORKEVENTS {
    pub lNetworkEvents: i32,
    pub iErrorCode: [i32; FD_MAX_EVENTS],
}
/// `FIONBIO`: 1 = non-blocking, 0 = blocking. `WSAEventSelect` forces the
/// socket non-blocking, which is why a bare `recv()` returns WSAEWOULDBLOCK.
pub const FIONBIO: c_int = 0x8004_667eu32 as c_int;

/// `_Notnull_`-free helper: a 4-byte little-endian port in host order.
pub fn htons(value: u16) -> u16 {
    value.to_be()
}

/// 127.0.0.1 as the four bytes `7f 00 00 01` in memory (network byte order).
pub const LOOPBACK_ADDR: u32 = u32::from_ne_bytes([127, 0, 0, 1]);

/// `c_ulong` is used by `setsockopt` for the timeout value; keep the type visible.
pub type DWORD = c_ulong;
