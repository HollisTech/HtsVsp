//! The trace level filter — `ComPort/internal.h`'s level table, written down once.
//!
//! PLAN.md §5 #11: `inc/htsvsp.h`'s comment says *"0 is log everything"*, while the filter
//! the C++ actually applies means **0 is errors only**. M7 preserves the filter and fixes
//! the documentation, so the table lives here rather than in a comment on a macro:
//!
//! | `SET_LOGLEVEL` | C++ constant | What it lets through |
//! |---|---|---|
//! | `0` | `TRACE_LEVEL_ERROR` (= `TRACE_LEVEL_ALWAYS`, `DPFLTR_ERROR_LEVEL`) | error/always lines only — **not** everything |
//! | `1` | *(unused, `internal.h` skips it)* | error lines only |
//! | `2` | `TRACE_LEVEL_INFO` (`DPFLTR_TRACE_LEVEL`) | errors + info |
//! | `3` | `TRACE_LEVEL_VERBOSE` (`DPFLTR_INFO_LEVEL`, `TRACE_LEVEL_MAX`) | everything |
//!
//! A line prints when its own level is **at or below** the current level
//! (`ComPort/internal.h:65-71`: `(Level) <= Globals.TraceLevel`), the opposite of the
//! "higher number, more important" convention. The odd inversion is the reference's and is
//! preserved: [quirk #11](../../../docs/rust-conversion/PLAN.md) is a documentation fix, not a
//! behaviour change, and the M2 golden transcript already recorded `GET_LOGLEVEL`/`REPORT`
//! answering this scale.
//!
//! One authority: the level lives here as a module static, so `SET_LOGLEVEL`, `GET_LOGLEVEL`,
//! `REPORT`, the `trace_at!` gate and the tests all read the same word. [`crate::driver::Globals`]
//! keeps its `trace_level()`/`set_trace_level()` methods as the call sites' spelling and
//! delegates — a second copy of a driver-wide setting is exactly the kind of drift D11 exists to
//! prevent, and it is what made the `SET_LOGLEVEL` range rule easy to state in two places.

use core::sync::atomic::{AtomicU32, Ordering};

/// `TRACE_LEVEL_ERROR` / `TRACE_LEVEL_ALWAYS` — `ComPort/internal.h:56-57`. The non-DBG startup
/// value (`driver.cpp:39-40`), so a release build prints only these until a level is set.
pub const TRACE_LEVEL_ERROR: u32 = 0;
/// `TRACE_LEVEL_INFO` (`DPFLTR_TRACE_LEVEL`) — `ComPort/internal.h:58`.
pub const TRACE_LEVEL_INFO: u32 = 2;
/// `TRACE_LEVEL_VERBOSE` (`DPFLTR_INFO_LEVEL`) — `ComPort/internal.h:59`, and `TRACE_LEVEL_MAX`
/// (`internal.h:62`): `SET_LOGLEVEL` above this is silently ignored.
pub const TRACE_LEVEL_VERBOSE: u32 = 3;
/// `TRACE_LEVEL_MAX` — `ComPort/internal.h:62`.
pub const MAX_LEVEL: u32 = TRACE_LEVEL_VERBOSE;

/// The driver-wide level, shared by every device instance — `Globals.TraceLevel`
/// (`driver.cpp:37-40`). `IOCTL_HTSVSP_SET_LOGLEVEL` writes it from any device's callback and
/// the reader thread reads it on every queued request, which is why it is atomic.
static LEVEL: AtomicU32 = AtomicU32::new(TRACE_LEVEL_ERROR);

/// The current trace level.
#[must_use]
pub fn level() -> u32 {
    LEVEL.load(Ordering::SeqCst)
}

/// Is a line at `requested` printable at `current`? The filter, without the side effect, so the
/// rule can be tested without a driver (and without touching the shared static).
#[must_use]
pub fn enabled_at(requested: u32, current: u32) -> bool {
    requested <= current
}

/// Is `requested` a level the driver accepts? `SET_LOGLEVEL` above `TRACE_LEVEL_MAX` is
/// **silently ignored** — the request still answers `STATUS_SUCCESS` (`queue.cpp:429-438`), and
/// the level simply does not move.
#[must_use]
pub fn is_acceptable(requested: u32) -> bool {
    requested <= MAX_LEVEL
}

/// Apply a level request to `level`, returning whether it was accepted. The whole range rule in
/// one place: an out-of-range request leaves the word untouched, which is the C++ behaviour and
/// probe case B8 (`PLAN.md` §7.3).
pub fn apply(level: &AtomicU32, requested: u32) -> bool {
    if !is_acceptable(requested) {
        return false;
    }
    level.store(requested, Ordering::SeqCst);
    true
}

/// `IOCTL_HTSVSP_SET_LOGLEVEL`'s effect — `queue.cpp:429-438`. Returns whether the level moved.
pub fn request_level(requested: u32) -> bool {
    apply(&LEVEL, requested)
}

/// Longest persisted path, in UTF-16 code units including the NUL terminator.
///
/// A fixed-size stack buffer rather than an allocation: this runs on the unload path, where the
/// process is being torn down and an allocator call has no business being.
pub const MAX_PERSISTED_PATH: usize = 64;

/// The driver's **evidence sink**: one line appended to a fixed path, so a session-0 harness can
/// read what the driver traced after the host process has gone.
///
/// This is the half of M6's deviation 2 that M7 promised to own. A UMDF host's
/// `OutputDebugStringA` output is not visible to a session-0 listener on the DUT (measured: 0
/// driver lines in 300 s across ten unload cycles, `harness-dbgcap-empty.log`), so a trace line
/// that only goes to the debug channel cannot be the evidence for "`WSACleanup` ran". §1.2 rules
/// ETW out as a non-goal, so the persisted line is the sink: the trace is still emitted, and this
/// is its readable copy. A caller that cannot persist (path too long, or a write failure) gets
/// `false` and keeps the trace line as the primary evidence.
///
/// # Safety
/// `path` must be NUL-terminated UTF-16 from this module's own buffer; `line` is a byte slice.
pub fn persist(path: &str, line: &[u8]) -> bool {
    if !fits(path) {
        return false;
    }
    let mut wide = [0u16; MAX_PERSISTED_PATH];
    let mut len = 0usize;
    for unit in path.encode_utf16() {
        wide[len] = unit;
        len += 1;
    }
    wide[len] = 0;
    // SAFETY: `wide[..=len]` is NUL-terminated and built just above; the path is absolute and
    // its parent directory is created by the harness, not by the driver.
    unsafe { htsvsp_wdf::win32::append_line(&wide[..=len], line).is_ok() }
}

/// Does `path` fit [`MAX_PERSISTED_PATH`] with its terminator? Split out because it is the only
/// part of [`persist`] that can be tested without writing to the DUT's disk.
#[must_use]
pub fn fits(path: &str) -> bool {
    // One unit is reserved for the NUL terminator, so the count must be strictly less.
    path.encode_utf16().count() < MAX_PERSISTED_PATH
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The sink's buffer arithmetic: the real path fits, one unit too many is refused rather than
    /// written past the end of the stack buffer.
    #[test]
    fn the_persisted_path_budget_is_the_buffer() {
        assert!(fits("C:\\ProgramData\\HtsVsp\\wsacleanup.log"));
        assert!(fits(&"a".repeat(MAX_PERSISTED_PATH - 1)));
        assert!(
            !fits(&"a".repeat(MAX_PERSISTED_PATH)),
            "terminator needs a slot"
        );
        assert!(!fits(&"a".repeat(MAX_PERSISTED_PATH + 1)));
    }

    /// `internal.h:56-62`, digit for digit. If this ever fails, the wire values changed and the
    /// golden transcript's `GET_LOGLEVEL`/`REPORT` records are no longer describing this table.
    #[test]
    fn the_level_table_matches_the_cpp() {
        assert_eq!(TRACE_LEVEL_ERROR, 0, "TRACE_LEVEL_ALWAYS is 0");
        assert_eq!(TRACE_LEVEL_INFO, 2, "level 1 is unused in internal.h");
        assert_eq!(TRACE_LEVEL_VERBOSE, 3);
        assert_eq!(MAX_LEVEL, 3, "TRACE_LEVEL_MAX");
    }

    /// §5 #11: the comment in `inc/htsvsp.h` claims 0 logs everything. It does not — 0 is
    /// errors only. This is the assertion that keeps the corrected documentation honest.
    #[test]
    fn zero_is_errors_only_not_everything() {
        assert!(
            enabled_at(TRACE_LEVEL_ERROR, TRACE_LEVEL_ERROR),
            "error lines print at 0"
        );
        assert!(
            !enabled_at(TRACE_LEVEL_INFO, TRACE_LEVEL_ERROR),
            "info lines do not print at 0"
        );
        assert!(
            !enabled_at(TRACE_LEVEL_VERBOSE, TRACE_LEVEL_ERROR),
            "verbose lines do not print at 0"
        );
    }

    /// The filter is `level <= current`, so 3 sees every class and 2 sees everything but verbose.
    #[test]
    fn a_higher_level_admits_more_lines() {
        assert!(enabled_at(TRACE_LEVEL_VERBOSE, TRACE_LEVEL_VERBOSE));
        assert!(!enabled_at(TRACE_LEVEL_VERBOSE, TRACE_LEVEL_INFO));
        assert!(enabled_at(TRACE_LEVEL_INFO, TRACE_LEVEL_INFO));
        assert!(enabled_at(TRACE_LEVEL_ERROR, TRACE_LEVEL_INFO));
    }

    /// Probe case B8: `SET_LOGLEVEL` out of range answers success and leaves the level alone.
    #[test]
    fn an_out_of_range_request_is_refused_and_changes_nothing() {
        let word = AtomicU32::new(TRACE_LEVEL_INFO);
        assert!(!apply(&word, 4), "4 is above TRACE_LEVEL_MAX");
        assert_eq!(word.load(Ordering::SeqCst), TRACE_LEVEL_INFO);
        assert!(!apply(&word, u32::MAX));
        assert_eq!(word.load(Ordering::SeqCst), TRACE_LEVEL_INFO);
        assert!(apply(&word, 0));
        assert_eq!(word.load(Ordering::SeqCst), TRACE_LEVEL_ERROR);
        assert!(apply(&word, 3));
        assert_eq!(word.load(Ordering::SeqCst), TRACE_LEVEL_VERBOSE);
    }
}
