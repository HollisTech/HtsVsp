//! Network layer (PLAN.md §2.1).
//!
//! * [`timers`] — the pure `calculateReadTimers` arithmetic (M4), unit-tested against the
//!   C++ branch table and wired onto the two WDF timers by [`client`].
//! * [`client`] — the client data path (M5): the outbound dial, the reader thread, the
//!   receive side of the read and the send side of the write.
//! * [`service`] — server mode (M6): the listener, the accept loop and the one-client-at-a-time
//!   hand-off to the same reader thread.
//! * [`shutdown`] — the teardown protocol both transports share (M6): stop flag, every event
//!   woken, sockets shut down, bounded joins, no `TerminateThread`, F9's drain.

pub mod client;
pub mod service;
pub mod shutdown;
pub mod timers;
