//! Spike IOCTL contract: codes, the stats struct both sides share, and the
//! pure helpers that are unit-testable without a WDK (PLAN.md §3 M1).
//!
//! This is deliberately *not* the HtsVsp ABI: M1 is a throwaway risk spike, so
//! the wire struct here is spike-local. The real ABI crate (`htsvsp-abi`,
//! bindgen over `inc/htsvsp.h`) is M2 and is never hand-written (PLAN.md D4).

use core::mem::size_of;

/// `FILE_DEVICE_UNKNOWN` is 0x22; the spike uses its own device type so an
/// accidental collision with a real IOCTL cannot be mistaken for success.
pub const FILE_DEVICE_SPIKE: u32 = 0x0083;

/// `CTL_CODE(DeviceType, Function, METHOD_BUFFERED (0), FILE_ANY_ACCESS (0))`.
const fn ctl(function: u32) -> u32 {
    (FILE_DEVICE_SPIKE << 16) | (function << 2)
}

pub const IOCTL_ECHO: u32 = ctl(0x800);
pub const IOCTL_CONNECT: u32 = ctl(0x801);
pub const IOCTL_RECV_PARK: u32 = ctl(0x802);
pub const IOCTL_PARK_CANCELABLE: u32 = ctl(0x803);
pub const IOCTL_ARM_TIMER: u32 = ctl(0x804);
pub const IOCTL_STATS: u32 = ctl(0x805);
/// Arms a deliberately *blocking* `recv()` in the driver thread with **no
/// request held**, so device removal has no outstanding IRP to defer (M1 DoD 5).
pub const IOCTL_RECV_BLOCK: u32 = ctl(0x806);

/// Maximum payload carried by one read completion (PLAN.md §3 M1 asks for a
/// 260-byte buffer because `HTS_VSP_CONFIG` is 260 bytes).
pub const PAYLOAD_MAX: usize = 260;

/// Counters read back by `IOCTL_STATS`. `#[repr(C)]` with a compile-time size
/// assertion because both the driver and the user-mode client map it over the
/// IOCTL buffer.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SpikeStats {
    pub echo_calls: u64,
    pub echo_last_len: u64,
    pub connect_ok: u64,
    pub connect_fail: u64,
    pub recv_calls: u64,
    pub recv_bytes: u64,
    pub recv_timeouts: u64,
    pub recv_errors: u64,
    pub park_retrieved: u64,
    pub park_completed: u64,
    pub park_failed: u64,
    pub cancel_events: u64,
    pub cancel_seen: u64,
    pub timer_fires: u64,
    pub timer_wakes: u64,
    pub stop_seen: u64,
    pub wait_iterations: u64,
    pub wait_last_index: u64,
    pub wait_failed: u64,
    pub sock_events: u64,
    pub dummy_hits: u64,
    pub unload_requested: u64,
    pub thread_joined: u64,
    // M1 diagnosis: lifecycle evidence. A request can only dispatch once the
    // host has seen PnP/power transitions, so these counters say whether a
    // missing dispatch is a power-state problem or a control-path problem.
    pub prepare_hardware: u64,
    pub release_hardware: u64,
    pub d0_entries: u64,
    pub d0_exits: u64,
    pub file_creates: u64,
    pub file_closes: u64,
    pub read_dispatched: u64,
    pub write_dispatched: u64,
    // M1 DoD 5: the background blocked recv (no request held) and its end.
    pub recv_block_started: u64,
    pub recv_block_ended: u64,
}

impl SpikeStats {
    pub const ZERO: Self = Self {
        echo_calls: 0,
        echo_last_len: 0,
        connect_ok: 0,
        connect_fail: 0,
        recv_calls: 0,
        recv_bytes: 0,
        recv_timeouts: 0,
        recv_errors: 0,
        park_retrieved: 0,
        park_completed: 0,
        park_failed: 0,
        cancel_events: 0,
        cancel_seen: 0,
        timer_fires: 0,
        timer_wakes: 0,
        stop_seen: 0,
        wait_iterations: 0,
        wait_last_index: 0,
        wait_failed: 0,
        sock_events: 0,
        dummy_hits: 0,
        unload_requested: 0,
        thread_joined: 0,
        prepare_hardware: 0,
        release_hardware: 0,
        d0_entries: 0,
        d0_exits: 0,
        file_creates: 0,
        file_closes: 0,
        read_dispatched: 0,
        write_dispatched: 0,
        recv_block_started: 0,
        recv_block_ended: 0,
    };
}

/// Size the client asserts before trusting a `STATS` reply.
#[allow(dead_code)]
pub const STATS_SIZE: usize = size_of::<SpikeStats>();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_codes_are_buffered_device_0x83() {
        // Low two bits are METHOD_BUFFERED, bits 14-15 are FILE_ANY_ACCESS.
        for code in [
            IOCTL_ECHO,
            IOCTL_CONNECT,
            IOCTL_RECV_PARK,
            IOCTL_PARK_CANCELABLE,
            IOCTL_ARM_TIMER,
            IOCTL_STATS,
            IOCTL_RECV_BLOCK,
        ] {
            assert_eq!(code & 0b11, 0, "method must be METHOD_BUFFERED");
            assert_eq!((code >> 14) & 0b11, 0, "access must be FILE_ANY_ACCESS");
            assert_eq!(code >> 16, FILE_DEVICE_SPIKE);
        }
        assert_eq!(IOCTL_ECHO, 0x0083_2000);
        assert_eq!(IOCTL_STATS, 0x0083_2014);
    }

    #[test]
    fn stats_layout_is_33_u64_words() {
        assert_eq!(STATS_SIZE, 33 * 8);
    }

    #[test]
    fn payload_max_matches_the_260_byte_case() {
        assert_eq!(PAYLOAD_MAX, 260);
    }
}
