#!/usr/bin/env bash
# Stage the M6 payload's inputs on the DUT over SMB: the Rust package the framework built
# (build.ps1 -buildSystem cargo -buildNumber 91), the three M6 harness tools, vspControl.exe,
# devcon.exe and the C++ baseline package for phase 1 and the restore step.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m6'
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"
TOOLS="$ROOT/bin/tools"

mkdir -p "$BASE/rust" "$BASE/cpp"
cp "$ROOT/bin/Release/x64/htsvsp/htsvsp.dll" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.inf" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.cat" \
   "$ROOT/bin/Release/x64/htsvsp/WDRLocalTestCert.cer" \
   "$ROOT/bin/Release/x64/vspControl.exe" \
   "$BASE/rust/"
cp "$DEVCON" "$BASE/devcon.exe"

for tool in service-peer dbgcap kobjcount; do
  if [ ! -f "$TOOLS/$tool.exe" ]; then
    echo "ERROR: no $tool.exe at $TOOLS (build with scripts/dut-smoke/build-m6-tools.sh)" >&2
    exit 4
  fi
  cp "$TOOLS/$tool.exe" "$BASE/"
done

# The C++ baseline package: the copy the M4/M5 runs left on the guest.
if [ ! -f "$BASE/cpp/HtsVsp.dll" ]; then
  mkdir -p "$BASE/cpp"
  cp //192.168.1.33/C\$/ProgramData/hermes-lc/m5/cpp/* "$BASE/cpp/" || true
fi

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/rust/vspControl.exe" \
         "$BASE/service-peer.exe" "$BASE/dbgcap.exe" "$BASE/kobjcount.exe" \
         "$BASE/cpp/HtsVsp.dll" "$BASE/cpp/htsvsp.inf" "$BASE/devcon.exe"; do
  if [ -f "$f" ]; then
    printf '%-22s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
  else
    printf '%-22s %s\n' "$(basename "$f")" "MISSING"
  fi
done
echo "staged into $BASE"
