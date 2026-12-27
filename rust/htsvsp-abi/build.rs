//! Generates the HtsVsp ABI from the C headers the C++ build compiles against
//! (PLAN.md D4 / M2). Nothing about the ABI is hand-written: the umbrella header
//! includes `inc/htsvsp.h` and `ComPort/serial.h`, and bindgen emits the structs,
//! their field offsets and the IOCTL codes.
//!
//! Requirements, and why they are not optional:
//!   * libclang — bindgen's parser. `LIBCLANG_PATH` must point at the directory
//!     holding `libclang.dll` (the lab uses the one shipped by the `clang` wheel).
//!   * an MSVC toolchain and the Windows 10 SDK headers — `inc/htsvsp.h` includes
//!     `<windows.h>` and `ComPort/serial.h` ends with `<ntddmodm.h>`. Both are
//!     discovered below, with `HTSPVSP_MSVC_INCLUDE` / `HTSPVSP_SDK_INCLUDE`
//!     available as explicit overrides.
//!
//! This build script is not part of the driver build: only `htsvsp-abi` and
//! `htsvsp-probe` depend on it, and neither links WDF.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .expect("rust/<crate> is two levels below the repository root")
        .to_path_buf();

    let header = manifest.join("include").join("htsvsp_abi.h");
    let htsvsp_h = root.join("inc").join("htsvsp.h");
    let serial_h = root.join("ComPort").join("serial.h");

    for watched in [&header, &htsvsp_h, &serial_h] {
        println!("cargo:rerun-if-changed={}", watched.display());
    }

    let sdk = windows_sdk_include();
    let msvc = msvc_include();

    let mut builder = bindgen::Builder::default()
        .header(header.to_string_lossy())
        .clang_arg("--target=x86_64-pc-windows-msvc")
        // inc/htsvsp.h is C++: it spells `bool` and refers to its structs without
        // the `struct` tag (that is how the C++ project compiles it). Parsing it
        // as C would need edits to a header the C++ build owns.
        .clang_arg("-xc++")
        .clang_arg("-std=c++17")
        .clang_arg("-fms-extensions")
        .clang_arg("-D_WIN32=1")
        // Only what the ABI is: the two struct families, their typedefs, the codes
        // and the transport enum. Everything else windows.h drags in is ignored.
        .allowlist_type("HTS_VSP_.*")
        .allowlist_type("SERIAL_(BAUD_RATE|LINE_CONTROL|TIMEOUTS)")
        .allowlist_type("htsvsp_abi_codes")
        .allowlist_var("HTSVSP_CODE_.*")
        .allowlist_var("HTS_VSP_TRANSPORT_.*")
        .allowlist_var("VSP_CODE_BASE")
        .allowlist_var("SERIAL_(LCR_BREAK|DATA_MASK|STOP_MASK|PARITY_MASK)")
        .allowlist_var("STOP_BIT.*")
        .allowlist_var("STOP_BITS_.*")
        .allowlist_var("(NO|ODD|EVEN|MARK|SPACE)_PARITY")
        .allowlist_var("SERIAL_(5|6|7|8)_DATA")
        .allowlist_var("SERIAL_(1|1_5|2)_STOP")
        .derive_default(false)
        .derive_debug(true)
        .derive_copy(true)
        .layout_tests(false)
        .generate_comments(true);

    for dir in msvc.iter().chain(sdk.iter()) {
        builder = builder.clang_arg(format!("-isystem{}", dir.display()));
    }

    let bindings = builder.generate().unwrap_or_else(|error| {
        panic!(
            "bindgen failed for {}: {error}\n\
                 Set LIBCLANG_PATH to the directory containing libclang.dll, and/or \
                 HTSPVSP_MSVC_INCLUDE / HTSPVSP_SDK_INCLUDE to the MSVC and Windows SDK \
                 Include directories.",
            header.display()
        )
    });

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("bindings.rs");
    bindings.write_to_file(&out).expect("write bindgen output");
}

/// `.../Windows Kits/10/Include/<version>/{ucrt,shared,um,winrt}`, newest first.
fn windows_sdk_include() -> Vec<PathBuf> {
    let roots = sdk_roots();
    for root in roots {
        let versions = match newest_versions(&root.join("Include")) {
            Some(versions) => versions,
            None => continue,
        };
        for version in versions {
            let base = root.join("Include").join(version);
            if base.join("um").join("windows.h").exists() {
                return ["ucrt", "shared", "um", "winrt"]
                    .iter()
                    .map(|part| base.join(part))
                    .collect();
            }
        }
    }
    panic!("no Windows 10 SDK headers found; set HTSPVSP_SDK_INCLUDE");
}

/// `.../VC/Tools/MSVC/<version>/include`, newest first.
fn msvc_include() -> Vec<PathBuf> {
    if let Ok(dir) = env::var("HTSPVSP_MSVC_INCLUDE") {
        return vec![PathBuf::from(dir)];
    }
    if let Ok(dir) = env::var("VCToolsInstallDir") {
        let include = PathBuf::from(dir).join("include");
        if include.join("vcruntime.h").exists() {
            return vec![include];
        }
    }
    for root in msvc_roots() {
        let tools = root.join("VC").join("Tools").join("MSVC");
        for version in newest_versions(&tools).unwrap_or_default() {
            let include = tools.join(&version).join("include");
            if include.join("vcruntime.h").exists() {
                return vec![include];
            }
        }
    }
    panic!("no MSVC include directory found; set HTSPVSP_MSVC_INCLUDE");
}

fn sdk_roots() -> Vec<PathBuf> {
    if let Ok(dir) = env::var("HTSPVSP_SDK_INCLUDE") {
        // An explicit override names the versioned Include directory itself.
        let base = PathBuf::from(dir);
        return vec![
            base.parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or(base),
        ];
    }
    if let Ok(dir) = env::var("WindowsSdkDir") {
        return vec![PathBuf::from(dir)];
    }
    [
        "C:/Program Files (x86)/Windows Kits/10",
        "C:/Program Files/Windows Kits/10",
    ]
    .iter()
    .map(PathBuf::from)
    .filter(|path| path.exists())
    .collect()
}

fn msvc_roots() -> Vec<PathBuf> {
    // Ask, rather than guess. `vswhere.exe` ships with every VS 2017+ installation and
    // reports the install directory whatever the folder is named: VS 2022 lives under
    // `.../2022`, VS 2026 under `.../18`. A hardcoded year list therefore stops working
    // the moment the toolchain moves - which is exactly what happened on the CI runner,
    // whose image carries VS2026 and nothing under `.../2022`. The explicit list stays as
    // a fallback for a machine without vswhere, and now names 18 (VS2026) as well.
    let mut roots = Vec::new();
    let vswhere =
        PathBuf::from("C:/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe");
    let vswhere_output = if vswhere.exists() {
        Command::new(&vswhere)
            .args(["-all", "-products", "*", "-property", "installationPath"])
            .output()
            .ok()
    } else {
        None
    };
    if let Some(output) = vswhere_output {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let path = PathBuf::from(line.trim());
            if !line.trim().is_empty() && path.is_dir() && !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    for year in ["2022", "18", "2019"] {
        for edition in ["Enterprise", "Professional", "Community", "BuildTools"] {
            let path = PathBuf::from(format!(
                "C:/Program Files/Microsoft Visual Studio/{year}/{edition}"
            ));
            if path.exists() && !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    roots
}

/// Versioned subdirectories, newest first, by dotted-numeric comparison.
fn newest_versions(dir: &Path) -> Option<Vec<String>> {
    let mut versions: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.starts_with("10.0.") || name.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .collect();
    if versions.is_empty() {
        return None;
    }
    versions.sort_by_key(|name| {
        name.split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    versions.reverse();
    Some(versions)
}
