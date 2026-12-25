#!/usr/bin/env bash
# Stage the M5 payload's inputs on the DUT over SMB: the Rust package the framework built
# (build.ps1 -buildSystem cargo -platforms x64 -buildNumber 88), the probe (with the
# `datapath` harness), vspControl.exe (the echo peer), devcon.exe, probe-read.exe (the
# positive control: the client that is known to move bytes on this driver) and the C++
# baseline package for phase 1 and the restore step.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m5'
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"
PROBE_READ="$ROOT/bin/tools/probe-read.exe"

mkdir -p "$BASE/rust" "$BASE/cpp"
cp "$ROOT/bin/Release/x64/htsvsp/htsvsp.dll" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.inf" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.cat" \
   "$ROOT/bin/Release/x64/htsvsp/WDRLocalTestCert.cer" \
   "$ROOT/bin/Release/x64/vspControl.exe" \
   "$BASE/rust/"
# The framework build drives cargo with an explicit target triple, so its artefacts land under
# rust/target/<triple>/release/; a bare `cargo build --release` puts them in rust/target/release/.
# Staging read only the latter and shipped a probe one review round old — visible in the
# transcript as CHECK text the source no longer contains. Prefer the triple directory: it is the
# build the package beside it came from.
PROBE="$ROOT/rust/target/x86_64-pc-windows-msvc/release/htsvsp-probe.exe"
if [ ! -f "$PROBE" ]; then
  PROBE="$ROOT/rust/target/release/htsvsp-probe.exe"
  echo "WARNING: no triple-qualified probe; staging $PROBE (a bare cargo build)" >&2
fi
cp "$PROBE" "$BASE/"
cp "$DEVCON" "$BASE/devcon.exe"
# The positive control is a *build artefact*, not a source file the payload compiles: a run
# whose control is missing must say so rather than silently measure nothing.
if [ ! -f "$PROBE_READ" ]; then
  echo "ERROR: no probe-read.exe at $PROBE_READ (build it with scripts/dut-smoke/build-probe-read.sh)" >&2
  exit 4
fi
cp "$PROBE_READ" "$BASE/"

# The C++ baseline package: the copy the M4 run left on the guest, which is the build the golden
# transcript was captured against. Phase 1 measures against it, so it has to be the same binary
# the fixture names.
if [ ! -f "$BASE/cpp/HtsVsp.dll" ]; then
  mkdir -p "$BASE/cpp"
  cp //192.168.1.33/C\$/ProgramData/hermes-lc/m4/cpp/* "$BASE/cpp/" || true
fi

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/rust/vspControl.exe" \
         "$BASE/htsvsp-probe.exe" "$BASE/probe-read.exe" "$BASE/cpp/HtsVsp.dll" \
         "$BASE/cpp/htsvsp.inf" "$BASE/devcon.exe"; do
  if [ -f "$f" ]; then
    printf '%-24s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
  else
    printf '%-24s %s\n' "$(basename "$f")" "MISSING"
  fi
done
echo "staged into $BASE"
