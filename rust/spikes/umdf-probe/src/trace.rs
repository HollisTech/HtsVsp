//! Spike-only tracing.
//!
//! The real port traces through `wdk::println!` → `OutputDebugStringA` plus a
//! level filter (PLAN.md §5 quirk #11, R13). That is unreadable in an unattended
//! DUT run, so the spike also appends to a file on disk: the file is the evidence
//! for the unload test, which happens *after* the device (and therefore its
//! IOCTL surface) is gone. This is a spike hack, not a design.

use std::io::Write;
use std::sync::Mutex;

pub const LOG_DIR: &str = r"C:\ProgramData\umdf-probe-spike";
pub const LOG_PATH: &str = r"C:\ProgramData\umdf-probe-spike\driver.log";

static LOCK: Mutex<()> = Mutex::new(());

pub fn line(msg: &str) {
    let _guard = LOCK.lock();
    write(msg);
}

/// Lock-free variant for callbacks: if a dispatch ever appears to vanish, the
/// difference between this and [`line`] tells us whether the mutex or the
/// dispatch path is at fault.
pub fn raw(msg: &str) {
    write(msg);
}

fn write(msg: &str) {
    let _ = std::fs::create_dir_all(LOG_DIR);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(LOG_PATH)
    {
        let _ = writeln!(file, "{msg}");
        let _ = file.flush();
    }
    // Also visible to a debugger / DebugView when one is attached.
    wdk::println!("umdf-probe: {msg}");
}

pub fn linef(args: core::fmt::Arguments<'_>) {
    line(&format!("{args}"));
}

#[macro_export]
macro_rules! tlog {
    ($($arg:tt)*) => {
        $crate::trace::linef(format_args!($($arg)*))
    };
}
