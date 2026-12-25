#!/usr/bin/env bash
# Stage the M4 payload's inputs on the DUT over SMB: the Rust package the framework
# built (build.ps1 -buildSystem cargo -platforms x64 -buildNumber 86), the parity
# probe, vspControl.exe, devcon.exe (root-enumerated devnode creation) and the C++
# baseline package for the restore step.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m4'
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

# The C++ baseline package for the restore step: the copy the M3 run left on the
# guest, which is the 777957de… build the golden transcript was captured against.
if [ ! -f "$BASE/cpp/HtsVsp.dll" ]; then
  cp //192.168.1.33/C\$/ProgramData/hermes-lc/m3/cpp/* "$BASE/cpp/"
fi

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/htsvsp-probe.exe" "$BASE/cpp/HtsVsp.dll" "$BASE/devcon.exe"; do
  printf '%-24s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
done
echo "staged into $BASE"
