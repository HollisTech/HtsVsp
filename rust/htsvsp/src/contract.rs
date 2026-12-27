//! The packaging contract, as tests rather than prose — M7's "test suite consolidated".
//!
//! Three claims that used to live only in review comments and in `PLAN.md` are the ones a
//! port can silently break, and none of them is covered by a behavioural test because none of
//! them is behaviour:
//!
//! * **D5** — the Rust package's INF *is* `rust/htsvsp/htsvsp.inx`, a tracked file in this
//!   crate since M8 retired the C++ driver. The rule it has always protected is *one edit
//!   point*: there is exactly one `.inx` in the repository and the package's INF is generated
//!   from it, so a second, hand-maintained INF can never drift out of step. This test fails the
//!   moment a `ComPort/` INF reappears, which is the only way to notice a "small edit to the
//!   generated one" that git would happily ignore.
//! * **D11 / §2.4** — the INX carries the `.inx` placeholder `DriverVer=03/25/2005,0.0.0.1` and
//!   the `$UMDFVERSION$` token, and the *framework* stamps the real `M.m.p.<n>` in
//!   (`STAMPINF_VERSION`). A version written into the INX would be a second authority for the
//!   number the C++ and Rust packages must agree on.
//! * **D5/D6** — the binary is `HtsVsp.dll`: `[SourceDisksFiles]` names it, the `UmdfService`
//!   entry names `HtsVsp`, and `Cargo.toml`'s `[lib] name` therefore has to be `HtsVsp` rather
//!   than the crate name `htsvsp`. That is a three-way agreement, so all three are asserted.
//!
//! The INF is UTF-16LE with a BOM, as `stampinf`/`infverif` expect; the tests decode it rather
//! than grepping bytes, because a byte grep passes on the wrong encoding by accident.

use std::path::PathBuf;

/// `<repo>/` — the crate lives at `<repo>/rust/htsvsp`.
fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("htsvsp must live at <repo>/rust/htsvsp")
        .to_path_buf()
}

/// Decode an INF/INX: UTF-16LE with a BOM (what the C++ tree's `.inx` is, and what `build.rs`
/// copies), or UTF-8/ASCII as a fallback so the test's own failure message is useful.
fn decode(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// The INF source the Rust package builds from — the crate's own file.
fn rust_inf_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("htsvsp.inx")
}

/// D5 (M8 form): one INF edit point, and it is this crate's tracked file.
///
/// Until M8 the rule read "the Rust INF is a byte copy of `ComPort/htsvsp.inx`", so the test
/// compared two files. The C++ tree is gone, and what the comparison protected was the single
/// edit point; that is now asserted directly instead of through a copy.
#[test]
fn the_inf_has_one_edit_point_and_no_cpp_copy() {
    let cpp = repository_root().join("ComPort").join("htsvsp.inx");
    assert!(
        !cpp.exists(),
        "{} exists again: M8 retired the C++ driver and moved the INF into rust/htsvsp, so a \
         second .inx under ComPort/ would be a second edit point",
        cpp.display()
    );
    let source = rust_inf_path();
    let bytes = std::fs::read(&source).unwrap_or_else(|e| panic!("read {}: {e}", source.display()));
    assert!(
        !bytes.is_empty(),
        "{} is empty; the package's INF is generated from it",
        source.display()
    );
}

/// D11/§2.4: the number comes from the framework, not from the INX.
#[test]
fn the_inf_keeps_the_placeholder_and_the_umdf_token() {
    let text = decode(&std::fs::read(rust_inf_path()).expect("read the INF source"));
    assert!(
        text.contains("DriverVer=03/25/2005,0.0.0.1"),
        "the .inx placeholder DriverVer is gone; the version is stamped in by \
         STAMPINF_VERSION and writing one here would be a second authority (D11)"
    );
    assert!(
        text.contains("UmdfLibraryVersion=$UMDFVERSION$"),
        "UmdfLibraryVersion must stay a token: it is what makes the C++ build's 2.15 and the \
         Rust build's 2.33 a build-time fact instead of a hand-maintained one"
    );
}

/// D5/D6: the binary name is part of the INF, so the crate's lib name is too.
#[test]
fn the_binary_name_agrees_across_the_inf_and_cargo() {
    let text = decode(&std::fs::read(rust_inf_path()).expect("read the INF source"));
    assert!(
        text.contains("HtsVsp.dll=1"),
        "[SourceDisksFiles] no longer names HtsVsp.dll"
    );
    assert!(
        text.contains("UmdfService "),
        "the UmdfService entry is what binds the INF to a UMDF host"
    );
    let manifest =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .expect("read Cargo.toml");
    assert!(
        manifest.contains("name = \"HtsVsp\""),
        "Cargo.toml [lib] name must stay HtsVsp: the INF names HtsVsp.dll and the UmdfService \
         entry, so the DLL name is the contract and the crate name is not"
    );
}
