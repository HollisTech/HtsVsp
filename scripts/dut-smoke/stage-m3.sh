#!/usr/bin/env bash
# Stage the M3 payload's inputs on the DUT over SMB: the Rust package the framework
# built, the C++ baseline package for the restore step, vspControl.exe, devcon.exe
# (root-enumerated devnode creation; pnputil cannot create one) and the test cert.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m3'
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"

mkdir -p "$BASE/rust" "$BASE/cpp"
cp "$ROOT/bin/Release/x64/htsvsp/htsvsp.dll" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.inf" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.cat" \
   "$ROOT/bin/Release/x64/htsvsp/WDRLocalTestCert.cer" \
   "$ROOT/bin/Release/x64/vspControl.exe" \
   "$BASE/rust/"
cp "$DEVCON" "$BASE/devcon.exe"

# The C++ baseline package: keep the copy the M0b run left on the guest, which is the
# 777957de… build the M2 golden transcript was captured against.
if [ ! -f "$BASE/cpp/HtsVsp.dll" ]; then
  cp //192.168.1.33/C\$/ProgramData/hermes-lc/m0b/cpp/* "$BASE/cpp/"
fi

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/cpp/HtsVsp.dll" "$BASE/devcon.exe"; do
  printf '%-40s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
done
echo "staged into $BASE"
