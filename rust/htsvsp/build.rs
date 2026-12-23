//! Build script for the HtsVsp driver.
//!
//! Two jobs, both of them contract work rather than convenience (PLAN.md §2.4,
//! §2.2):
//!
//! 1. **D5** - `ComPort/htsvsp.inx` is the single edit point for the INF. It is
//!    copied here byte-identically on every build, and the copy is gitignored, so
//!    the Rust build consumes the C++ tree's INF instead of keeping a second one
//!    in step by hand.
//! 2. **D11** - the same `ComPort/htsvsp.rc` and the same generated
//!    `inc/ntverp.h` are compiled into this DLL by `embed-resource`, so its
//!    `VERSIONINFO` carries the same strings as the C++ build for the same build
//!    number. A missing header aborts with one line naming the framework script,
//!    because a bare `cargo build` on a fresh clone cannot create it and an
//!    `rc.exe` error would not say why.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repository_root = manifest
        .parent()
        .and_then(|p| p.parent())
        .ok_or("htsvsp must live at <repo>/rust/htsvsp")?
        .to_path_buf();

    // D5: the INF is a build product of the C++ tree's .inx.
    let inx_source = repository_root.join("ComPort").join("htsvsp.inx");
    if !inx_source.exists() {
        return Err(format!("cannot find {} (D5)", inx_source.display()).into());
    }
    std::fs::copy(&inx_source, manifest.join("htsvsp.inx"))?;
    println!("cargo:rerun-if-changed={}", inx_source.display());

    // D11: the resource. The header is gitignored, so its absence is the normal
    // state of a fresh clone and needs to say what to run.
    let include_dir = repository_root.join("inc");
    let ntverp = include_dir.join("ntverp.h");
    if !ntverp.exists() {
        return Err(
            "inc/ntverp.h is missing, and it is a gitignored build product: \
             run BuildTools\\build.ps1 -buildSystem cargo from the repository root, \
             which creates it with versionfiles.ps1. A bare cargo build cannot."
                .into(),
        );
    }
    let resource = repository_root.join("ComPort").join("htsvsp.rc");
    for watched in [
        resource.clone(),
        ntverp.clone(),
        include_dir.join("version.h"),
    ] {
        println!("cargo:rerun-if-changed={}", watched.display());
    }
    // `compile` aborts the build on an rc.exe failure, so the result carries
    // nothing the script acts on; bind the value rather than leave it unused.
    let _resource = embed_resource::compile(
        &resource,
        embed_resource::ParamsIncludeDirs([include_dir.clone()]),
    );

    Ok(wdk_build::configure_wdk_binary_build()?)
}
