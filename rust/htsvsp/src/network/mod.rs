//! Network layer (PLAN.md §2.1).
//!
//! * [`timers`] — the pure `calculateReadTimers` arithmetic (M4), unit-tested against the
//!   C++ branch table and wired onto the two WDF timers by [`client`].
//! * [`client`] — the client data path (M5): the outbound dial, the reader thread, the
//!   receive side of the read and the send side of the write.
//!
//! The listener (`service.rs`) and the shutdown protocol are M6; there is deliberately no
//! `bind`/`listen`/`accept` anywhere in the driver yet.

pub mod client;
pub mod timers;
