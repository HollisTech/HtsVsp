//! Re-export of the spike's IOCTL contract.
//!
//! The definitions live in the `spike-abi` crate so the driver, the client and
//! `cargo test` all read one copy: a second `SpikeStats` in the client would
//! silently disagree with the driver's after any field is added (it did, before
//! this crate existed).

pub use spike_abi::*;
