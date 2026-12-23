//! Build script for the M1 spike driver.
//!
//! `wdk_build::configure_wdk_binary_build()` supplies the linker/import-library
//! configuration for a UMDF driver and hard-errors if `+crt-static` is missing
//! (see `../.cargo/config.toml`).

fn main() -> Result<(), wdk_build::ConfigError> {
    wdk_build::configure_wdk_binary_build()
}
