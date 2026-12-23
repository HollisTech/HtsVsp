#!/usr/bin/env bash
# Stage the 1.0.0.94 package and the lifecycle probes into this card's private
# guest namespace (C:\ProgramData\hermes-lc). Touches nothing the other cards
# use (hermes-smoke\, hermes-dut, the device itself).
set -eu
REPO='/c/Users/markr/localdocs/git/gitHub/VirtualSerial'
# probe binaries: pass their directory as $1 (default: bin/Release/x64)
PROBES="${1:-$REPO/bin/Release/x64}"
BASE='//192.168.1.33/C$/ProgramData/hermes-lc'
PKG="$BASE/package"

mkdir -p "$PKG"
cp "$REPO/bin/Release/x64/htsVsp/HtsVsp.dll"  "$PKG/HtsVsp.dll"
cp "$REPO/bin/Release/x64/htsVsp/htsvsp.inf"  "$PKG/htsvsp.inf"
cp "$REPO/bin/Release/x64/htsVsp/htsvsp.cat"  "$PKG/htsvsp.cat"
cp "$REPO/bin/Release/x64/vspControl.exe"     "$PKG/vspControl.exe"
cp "$PROBES/probe-lifecycle.exe"                "$BASE/probe-lifecycle.exe"
cp "$PROBES/probe-read.exe"                     "$BASE/probe-read.exe"

echo "--- staged ---"
for f in "$PKG"/HtsVsp.dll "$PKG"/htsvsp.inf "$PKG"/htsvsp.cat "$PKG"/vspControl.exe \
         "$BASE"/probe-lifecycle.exe "$BASE"/probe-read.exe; do
  printf '%-24s %8s bytes  sha256=%s\n' "$(basename "$f")" "$(stat -c %s "$f")" \
    "$(sha256sum "$f" | cut -d' ' -f1 | cut -c1-16)"
done
