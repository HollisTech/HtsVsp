//! `htsvsp-wdf` — the internal safe layer over `wdk-sys` (PLAN.md §2.1, R2).
//!
//! `crates/wdk` ships almost nothing the port needs: VirtualSerial calls 34
//! distinct `Wdf*` functions and none of them have a safe wrapper upstream. Without
//! this crate every one of those calls would be an inline `unsafe` block inside the
//! driver's own modules, where a missed `// SAFETY:` note is invisible. So all raw
//! WDF calls the driver makes live here, behind signatures a caller can reason
//! about, and the modules that hold pure logic (the COM-name rules) are unit-tested
//! on the build host through `wdk-sys`'s `test-stubs` feature.
//!
//! This crate is **not** a driver package and carries no
//! `[package.metadata.wdk]`: only `htsvsp` does, because `wdk-build` accepts one
//! WDK configuration per build graph (R5).
//!
//! The surface is built milestone by milestone (R2 says M2–M4), so it holds
//! exactly what the milestone that needed it added — nothing speculative.

#![deny(unsafe_op_in_unsafe_fn)]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

pub mod context;
pub mod nt;
pub mod property;
pub mod queue;
pub mod registry;
pub mod request;
pub mod unicode;
pub mod win32;

/// Re-exported so the macros this crate exports can name the bindings without
/// every caller having to depend on `wdk-sys` directly.
pub use wdk_sys;
