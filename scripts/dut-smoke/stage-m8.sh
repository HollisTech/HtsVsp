#!/usr/bin/env bash
# Stage the M8 payload's inputs on the DUT over SMB: the Rust package the framework
# built (build.ps1 -buildSystem cargo -platforms x64 -buildNumber <n>), the parity
# probe, vspControl.exe and devcon.exe.
#
# Deliberately NO C++ package: M8's first definition of done is "full parity matrix
# green on a clean install of the Rust package (not an upgrade over the C++ one)", so
# the payload has nothing C++ to fall back to and its purge step is the only thing
# that can put the guest in a clean state.
#
# The WinDbg engine (kd.exe + the DLLs beside it) is staged too: M8's second
# definition of done is a WinDbg session over a Xen/XCP-ng pty, and the debugger runs
# on the same guest that holds the virtual COM port. kd.exe loads its engine from its
# own directory, so the little that kd needs at run time - the exe and the root DLLs -
# is copied; exts/winext and the other tools are not needed for a serial kd attach.
set -eu
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m8'
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"
KIT='/c/Program Files (x86)/Windows Kits/10/Debuggers/x64'

mkdir -p "$BASE/rust" "$BASE/kd"
cp "$ROOT/bin/Release/x64/htsvsp/htsvsp.dll" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.pdb" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.inf" \
   "$ROOT/bin/Release/x64/htsvsp/htsvsp.cat" \
   "$ROOT/bin/Release/x64/htsvsp/WDRLocalTestCert.cer" \
   "$ROOT/bin/Release/x64/vspControl.exe" \
   "$BASE/rust/"
cp "$ROOT/rust/target/release/htsvsp-probe.exe" "$BASE/"
cp "$DEVCON" "$BASE/devcon.exe"
cp "$KIT/kd.exe" "$BASE/kd/"
cp "$KIT"/*.dll "$BASE/kd/"

for f in "$BASE/rust/htsvsp.dll" "$BASE/rust/htsvsp.inf" "$BASE/htsvsp-probe.exe" \
         "$BASE/devcon.exe" "$BASE/kd/kd.exe" "$BASE/kd/dbgeng.dll"; do
  printf '%-24s %s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-32)"
done
echo "staged into $BASE (kd: $(ls "$BASE/kd" | wc -l) files)"
