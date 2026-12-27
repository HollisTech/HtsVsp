#!/usr/bin/env bash
# Stage the M8 payload's inputs on the DUT over SMB: the Rust package the framework
# built (build.ps1 -buildSystem cargo -platforms x64 -buildNumber <n>), the parity
# probe, vspControl.exe and devcon.exe.
#
# Deliberately NO C++ package: M8's first definition of done is "full parity matrix
# green on a clean install of the Rust package (not an upgrade over the C++ one)", so
# the payload has nothing C++ to fall back to and its purge step is the only thing
# that can put the guest in a clean state.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m8'
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"

mkdir -p "$BASE/rust"
cp "$ROOT/bin/Release/x64/htsvsp/htsvsp.dll" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.inf" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.cat" \
   "$ROOT/bin/Release/x64/htsvsp/WDRLocalTestCert.cer" \
   "$ROOT/bin/Release/x64/vspControl.exe" \
   "$BASE/rust/"
cp "$ROOT/rust/target/release/htsvsp-probe.exe" "$BASE/"
cp "$DEVCON" "$BASE/devcon.exe"

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/htsvsp-probe.exe" "$BASE/devcon.exe"; do
  printf '%-24s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
done
echo "staged into $BASE"
