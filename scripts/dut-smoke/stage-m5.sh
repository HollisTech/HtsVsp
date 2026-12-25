#!/usr/bin/env bash
# Stage the M5 payload's inputs on the DUT over SMB: the Rust package the framework built
# (build.ps1 -buildSystem cargo -platforms x64 -buildNumber 87), the probe (now with the
# `datapath` harness), vspControl.exe (the echo peer), devcon.exe and the C++ baseline package
# for phase 1 and the restore step.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m5'
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"

mkdir -p "$BASE/rust" "$BASE/cpp"
cp "$ROOT/bin/Release/x64/htsvsp/htsvsp.dll" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.inf" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.cat" \
   "$ROOT/bin/Release/x64/htsvsp/WDRLocalTestCert.cer" \
   "$ROOT/bin/Release/x64/vspControl.exe" \
   "$BASE/rust/"
cp "$ROOT/rust/target/release/htsvsp-probe.exe" "$BASE/"
cp "$DEVCON" "$BASE/devcon.exe"

# The C++ baseline package: the copy the M4 run left on the guest, which is the build the golden
# transcript was captured against. Phase 1 measures against it, so it has to be the same binary
# the fixture names.
if [ ! -f "$BASE/cpp/HtsVsp.dll" ]; then
  mkdir -p "$BASE/cpp"
  cp //192.168.1.33/C\$/ProgramData/hermes-lc/m4/cpp/* "$BASE/cpp/" || true
fi

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/rust/vspControl.exe" \
         "$BASE/htsvsp-probe.exe" "$BASE/cpp/HtsVsp.dll" "$BASE/cpp/htsvsp.inf" "$BASE/devcon.exe"; do
  if [ -f "$f" ]; then
    printf '%-24s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
  else
    printf '%-24s %s\n' "$(basename "$f")" "MISSING"
  fi
done
echo "staged into $BASE"
