//! The three Win32 calls the probe needs, spelled out rather than pulled in.
//!
//! `NtDeviceIoControlFile` and not `DeviceIoControl`: the parity matrix records
//! the driver's exact `NTSTATUS`, and `DeviceIoControl` maps it onto a Win32
//! error first (`STATUS_INVALID_PARAMETER` becomes `ERROR_INVALID_PARAMETER`,
//! `STATUS_BUFFER_TOO_SMALL` becomes `ERROR_INSUFFICIENT_BUFFER`), which loses
//! information the M4 diff needs. The native call also hands back the
//! `IoStatusBlock` directly, so `Information` is the driver's own count.

use core::ffi::c_void;

pub type Handle = isize;

pub const INVALID_HANDLE_VALUE: Handle = -1;

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_SHARE_READ: u32 = 0x0000_0001;
pub const FILE_SHARE_WRITE: u32 = 0x0000_0002;
pub const OPEN_EXISTING: u32 = 3;
pub const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

pub const WAIT_OBJECT_0: u32 = 0;

/// `IO_STATUS_BLOCK`: the driver's status and the information it completed with.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IoStatusBlock {
    pub status: i32,
    pub information: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    pub fn CreateEventW(
        attributes: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> Handle;
    pub fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    pub fn CloseHandle(handle: Handle) -> i32;
    pub fn GetLastError() -> u32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    pub fn NtReadFile(
        file: Handle,
        event: Handle,
        apc_routine: *const c_void,
        apc_context: *const c_void,
        io_status: *mut IoStatusBlock,
        buffer: *mut c_void,
        length: u32,
        byte_offset: *mut i64,
        key: *mut u32,
    ) -> i32;
    pub fn NtWriteFile(
        file: Handle,
        event: Handle,
        apc_routine: *const c_void,
        apc_context: *const c_void,
        io_status: *mut IoStatusBlock,
        buffer: *mut c_void,
        length: u32,
        byte_offset: *mut i64,
        key: *mut u32,
    ) -> i32;
    /// `NtCancelIoFileEx`: cancel the one request whose `IO_STATUS_BLOCK` is named, rather than
    /// every request on the handle. The status is the cancellation's own, which is what lets
    /// `datapath cancel` tell "cancelled this request" from "there was nothing to cancel".
    pub fn NtCancelIoFileEx(
        file: Handle,
        request_to_cancel: *mut IoStatusBlock,
        io_status: *mut IoStatusBlock,
    ) -> i32;
    pub fn NtDeviceIoControlFile(
        file: Handle,
        event: Handle,
        apc_routine: *const c_void,
        apc_context: *const c_void,
        io_status: *mut IoStatusBlock,
        code: u32,
        input: *mut c_void,
        input_len: u32,
        output: *mut c_void,
        output_len: u32,
    ) -> i32;
}

/// `\\.\COM3` from `COM3`, as a NUL-terminated UTF-16 buffer.
pub fn dos_device_path(port: &str) -> Vec<u16> {
    let mut path: Vec<u16> = "\\\\.\\".encode_utf16().collect();
    path.extend(port.encode_utf16());
    path.push(0);
    path
}

/// Opens the port for overlapped I/O.
///
/// Overlapped matters even though the probe waits for every request: on a
/// handle opened for synchronous I/O the I/O manager blocks inside the call, so
/// `IOCTL_SERIAL_WAIT_ON_MASK` (which the driver parks and completes only when
/// another request arrives) could not be given a timeout or reported as pending.
pub fn open_port(port: &str) -> std::io::Result<Handle> {
    let path = dos_device_path(port);
    // SAFETY: `path` is a NUL-terminated UTF-16 buffer that outlives the call;
    // the remaining arguments are constants and NULLs the API is documented to
    // accept for a plain open.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            core::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        // SAFETY: no state is required to read the calling thread's last error.
        let error = unsafe { GetLastError() };
        return Err(std::io::Error::from_raw_os_error(error as i32));
    }
    Ok(handle)
}

/// An **auto-reset** event, created fresh for each overlapped request.
///
/// Auto-reset is the right shape now that the event belongs to one request: the wait that
/// consumes the signal also clears it, so no `ResetEvent` bookkeeping exists to get wrong. The
/// earlier shared manual-reset event could not say which request had signalled it.
pub fn create_event() -> std::io::Result<Handle> {
    // SAFETY: default attributes, unnamed, auto reset, initially unsignalled.
    let handle = unsafe { CreateEventW(core::ptr::null(), 0, 0, core::ptr::null()) };
    if handle == 0 {
        // SAFETY: as above.
        return Err(std::io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        ));
    }
    Ok(handle)
}
