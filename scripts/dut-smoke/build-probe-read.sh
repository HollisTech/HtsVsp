#!/usr/bin/env bash
# Build scripts/dut-smoke/probe-read.exe -- the M5 positive control -- from its own source.
#
# probe-read.c is the client that is known to move bytes on this driver (runbook R-22: 5/5
# scenarios, exit 0, twice in a row). The M5 payload runs it first in each phase so that a
# "both drivers failed identically" line can be read as a harness defect with evidence,
# instead of as two broken drivers. A hand-built copy on the guest is exactly the kind of
# parallel artefact that goes stale, so the payload stages this build and nothing else.
#
# Output: bin/tools/probe-read.exe (`/bin` is git-ignored: a build artefact, not a source).
# usage:  scripts/dut-smoke/build-probe-read.sh
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="$ROOT/scripts/dut-smoke/probe-read.c"
INC="$ROOT/inc"
OUT_DIR="$ROOT/bin/tools"
OUT="$OUT_DIR/probe-read.exe"
VSWHERE="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"

[ -f "$SRC" ] || { echo "no source at $SRC" >&2; exit 2; }
[ -f "$VSWHERE" ] || { echo "no vswhere.exe at $VSWHERE" >&2; exit 3; }

VSPATH=$("$VSWHERE" -latest -products '*' \
    -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 \
    -property installationPath | tr -d '\r')
[ -n "$VSPATH" ] || { echo "vswhere found no VS with the C++ toolset" >&2; exit 4; }
DEVCMD="$VSPATH/Common7/Tools/vsdevcmd.bat"
[ -f "$DEVCMD" ] || { echo "no vsdevcmd.bat under $VSPATH" >&2; exit 5; }

mkdir -p "$OUT_DIR"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cp "$SRC" "$WORK/probe-read.c"
WORK_WIN=$(cygpath -w "$WORK")
INC_WIN=$(cygpath -w "$INC")

cat > "$WORK/build.cmd" <<EOF
@echo off
call "$(cygpath -w "$DEVCMD")" -arch=amd64 -host_arch=amd64 -no_logo >nul || exit 9
pushd "$WORK_WIN" || exit 8
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS /I "$INC_WIN" probe-read.c /Fe:probe-read.exe /link ws2_32.lib || exit 7
popd
EOF

cmd.exe /c "$WORK_WIN\\build.cmd" || {
    echo "probe-read build failed" >&2
    exit 6
}
cp "$WORK/probe-read.exe" "$OUT"
echo "built $OUT"
sha256sum "$OUT"
