//! Network layer (PLAN.md §2.1).
//!
//! M4 owns only [`timers`] — the pure `calculateReadTimers` arithmetic the IOCTL
//! milestone has to unit-test. The Winsock layer itself (`client.rs` for the
//! connect/reader path, `service.rs` for the listener) arrives with M5 and M6, so
//! there is deliberately no socket handle anywhere in the driver yet.

// M4 lands the arithmetic and its tests; the two WDF timers that consume it are
// M5's, so in a driver build (as opposed to `cargo test`) nothing calls it yet.
#[allow(dead_code)]
pub mod timers;
