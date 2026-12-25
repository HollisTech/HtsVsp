//! `calculateReadTimers` — the pure arithmetic half (PLAN.md M4).
//!
//! `ComPort/network.cpp:482` interleaves three things: the `MAXULONG` sentinel
//! rules, the timer starts, and the device-context fields the read path reads.
//! Only the arithmetic is portable without a queue and a socket, so it lives here,
//! and M5 wires the result onto the two WDF timers. The rules are transcribed
//! exactly — including the branch that sets **nothing** (`ReadIntervalTimeout ==
//! MAXULONG` with `ReadTotalTimeoutMultiplier == MAXULONG` and
//! `ReadTotalTimeoutConstant == MAXULONG`, below), because a data-path regression
//! that starts from a "cleaned up" version of this function would be very hard to
//! see.
//!
//! The relative-time conversion is the WDF macro `WDF_REL_TIMEOUT_IN_MS(ms)`:
//! `-10_000 * ms` (100 ns units, negative because it is relative).

use htsvsp_abi::SERIAL_TIMEOUTS;

/// What `calculateReadTimers` decided, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadTimers {
    pub use_interval_timer: bool,
    /// `ReadIntervalTimeout`, when the interval timer is used.
    pub interval_ms: u32,
    pub use_total_timer: bool,
    /// `NumberNeededForRead × multiplier + constant`, when the total timer is used.
    pub total_ms: u64,
    /// `ReadIntervalTimeout == MAXULONG` with both total values zero: return
    /// immediately with whatever has arrived.
    pub return_with_whats_present: bool,
    /// `ReadIntervalTimeout == MAXULONG` in the "OS/2 style" configurations: the
    /// total timer is the bound, and a partial read completes.
    pub os2ssreturn: bool,
    /// `ReadIntervalTimeout == MAXULONG`, multiplier `MAXULONG`, a real constant:
    /// treat the whole request as one unit.
    pub crunch_down_to_one: bool,
}

/// `WDF_REL_TIMEOUT_IN_MS(ms)`.
#[must_use]
pub fn relative_timeout(ms: u64) -> i64 {
    -(ms as i64) * 10_000
}

/// `calculateReadTimers` (`ComPort/network.cpp:482`).
///
/// `number_needed_for_read` is the request length the read path set from the
/// caller's buffer before calling (`requestContext->Length`).
#[must_use]
pub fn calculate_read_timers(
    timeouts: &SERIAL_TIMEOUTS,
    number_needed_for_read: u32,
) -> ReadTimers {
    let mut timers = ReadTimers::default();

    if timeouts.ReadIntervalTimeout != 0 && timeouts.ReadIntervalTimeout != u32::MAX {
        timers.use_interval_timer = true;
        timers.interval_ms = timeouts.ReadIntervalTimeout;
    }

    let mut multiplier = 0u32;
    let mut constant = 0u32;

    if timeouts.ReadIntervalTimeout == u32::MAX {
        if timeouts.ReadTotalTimeoutConstant == 0 && timeouts.ReadTotalTimeoutMultiplier == 0 {
            timers.return_with_whats_present = true;
        } else if timeouts.ReadTotalTimeoutConstant != u32::MAX
            && timeouts.ReadTotalTimeoutMultiplier != u32::MAX
        {
            timers.use_total_timer = true;
            timers.os2ssreturn = true;
            multiplier = timeouts.ReadTotalTimeoutMultiplier;
            constant = timeouts.ReadTotalTimeoutConstant;
        } else if timeouts.ReadTotalTimeoutConstant != u32::MAX
            && timeouts.ReadTotalTimeoutMultiplier == u32::MAX
        {
            timers.use_total_timer = true;
            timers.os2ssreturn = true;
            timers.crunch_down_to_one = true;
            multiplier = 0;
            constant = timeouts.ReadTotalTimeoutConstant;
        }
        // The remaining case (constant == MAXULONG) sets nothing at all: not a
        // return-immediately, not a total timer. That is the C++ (`network.cpp:517-551`)
        // and it is preserved rather than "fixed".
    } else if timeouts.ReadTotalTimeoutMultiplier != 0 || timeouts.ReadTotalTimeoutConstant != 0 {
        timers.use_total_timer = true;
        multiplier = timeouts.ReadTotalTimeoutMultiplier;
        constant = timeouts.ReadTotalTimeoutConstant;
    }

    if timers.use_total_timer {
        // `UInt32x32To64(NumberNeededForRead, multiplier) + constant`, widened to
        // 64 bits exactly as the C++ does.
        timers.total_ms =
            u64::from(number_needed_for_read) * u64::from(multiplier) + u64::from(constant);
    }

    timers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeouts(values: [u32; 5]) -> SERIAL_TIMEOUTS {
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: values[0],
            ReadTotalTimeoutMultiplier: values[1],
            ReadTotalTimeoutConstant: values[2],
            WriteTotalTimeoutMultiplier: values[3],
            WriteTotalTimeoutConstant: values[4],
        }
    }

    /// The fixture table the M4 definition of done asks for, one row per branch of
    /// the C++ function. `P0` did not capture a `calculateReadTimers` table (it
    /// captured the IOCTL profile and the serial baseline), so these expectations
    /// are derived from `network.cpp:482-592` and stated as the C++ would answer —
    /// recorded as a deviation in the milestone's evidence.
    #[test]
    fn the_branch_table_matches_the_cpp() {
        // interval = MAXULONG, multiplier = 0, constant = 0: return what is present.
        let timers = calculate_read_timers(&timeouts([u32::MAX, 0, 0, 0, 0]), 64);
        assert_eq!(
            timers,
            ReadTimers {
                return_with_whats_present: true,
                ..ReadTimers::default()
            }
        );

        // interval = MAXULONG, multiplier = MAXULONG, constant = MAXULONG: no timer
        // and no early return - the C++'s fall-through case (`network.cpp:517-551`).
        // Note the constant, not the multiplier, is what decides this: constant 0
        // with multiplier MAXULONG is the crunch branch below, not "nothing".
        let timers = calculate_read_timers(&timeouts([u32::MAX, u32::MAX, u32::MAX, 0, 0]), 64);
        assert_eq!(timers, ReadTimers::default());

        // interval = MAXULONG, multiplier = MAXULONG, constant = 250: OS/2 style,
        // crunched to one unit, so the constant alone is the bound.
        let timers = calculate_read_timers(&timeouts([u32::MAX, u32::MAX, 250, 0, 0]), 64);
        assert_eq!(
            timers,
            ReadTimers {
                use_total_timer: true,
                total_ms: 250,
                os2ssreturn: true,
                crunch_down_to_one: true,
                ..ReadTimers::default()
            }
        );

        // interval = MAXULONG, multiplier = 3, constant = 250: OS/2 style with the
        // multiplier honoured.
        let timers = calculate_read_timers(&timeouts([u32::MAX, 3, 250, 0, 0]), 64);
        assert_eq!(
            timers,
            ReadTimers {
                use_total_timer: true,
                total_ms: 64 * 3 + 250,
                os2ssreturn: true,
                ..ReadTimers::default()
            }
        );

        // interval = 0, multiplier = 0, constant = 0: nothing at all - a read with no
        // timeouts set never times out (that is B1's ~1.5 s `STATUS_TIMEOUT`, which
        // comes from the 3 x WaitUnits poll, not from here).
        let timers = calculate_read_timers(&timeouts([0, 0, 0, 0, 0]), 64);
        assert_eq!(timers, ReadTimers::default());

        // interval = 0, multiplier = 10, constant = 50: a plain total timer.
        let timers = calculate_read_timers(&timeouts([0, 10, 50, 0, 0]), 100);
        assert_eq!(
            timers,
            ReadTimers {
                use_total_timer: true,
                total_ms: 100 * 10 + 50,
                ..ReadTimers::default()
            }
        );

        // interval = 100 only: the interval timer, no total timer.
        let timers = calculate_read_timers(&timeouts([100, 0, 0, 0, 0]), 64);
        assert_eq!(
            timers,
            ReadTimers {
                use_interval_timer: true,
                interval_ms: 100,
                ..ReadTimers::default()
            }
        );

        // interval = 100 plus a plain total timer: both.
        let timers = calculate_read_timers(&timeouts([100, 1, 5, 0, 0]), 10);
        assert_eq!(
            timers,
            ReadTimers {
                use_interval_timer: true,
                interval_ms: 100,
                use_total_timer: true,
                total_ms: 15,
                ..ReadTimers::default()
            }
        );
    }

    #[test]
    fn the_write_timeouts_are_ignored() {
        // The C++ reads only the three read fields; the write pair must not change
        // the answer.
        let a = calculate_read_timers(&timeouts([0, 1, 2, 0, 0]), 10);
        let b = calculate_read_timers(&timeouts([0, 1, 2, 999, 999]), 10);
        assert_eq!(a, b);
    }

    #[test]
    fn the_total_is_widened_not_wrapped() {
        // 4 GB x 4 GB would wrap a 32-bit multiply; the C++ widens first, so the
        // caller gets a huge bound instead of a tiny one.
        let timers = calculate_read_timers(&timeouts([0, 0xffff_ffff, 0xffff_ffff, 0, 0]), 4);
        assert_eq!(
            timers.total_ms,
            u64::from(4u32) * u64::from(0xffff_ffffu32) + u64::from(0xffff_ffffu32)
        );
        assert!(timers.total_ms > u64::from(u32::MAX));
    }

    #[test]
    fn relative_timeouts_are_negative_100ns_units() {
        assert_eq!(relative_timeout(0), 0);
        assert_eq!(relative_timeout(1), -10_000);
        assert_eq!(relative_timeout(250), -2_500_000);
    }
}
