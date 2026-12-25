#!/usr/bin/env bash
# Build the M6 harness tools from their own sources, the same way build-probe-read.sh builds the
# M5 control: a repo build artefact in bin/tools (git-ignored), never a copy someone made by hand
# on the guest.
#
#   service-peer.exe  the TCP peer + COM application: server-mode flow and a held pending read
#   dbgcap.exe        OutputDebugStringA listener: proves the WSACleanup trace line
#   kobjcount.exe     counts \KernelObjects: the ten-cycle stability measurement
#
# usage:  scripts/dut-smoke/build-m6-tools.sh
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC_DIR="$ROOT/scripts/dut-smoke"
OUT_DIR="$ROOT/bin/tools"
VSWHERE="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"

for name in service-peer dbgcap kobjcount; do
  [ -f "$SRC_DIR/$name.c" ] || { echo "no source at $SRC_DIR/$name.c" >&2; exit 2; }
done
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
cp "$SRC_DIR"/service-peer.c "$SRC_DIR"/dbgcap.c "$SRC_DIR"/kobjcount.c "$WORK/"
WORK_WIN=$(cygpath -w "$WORK")

cat > "$WORK/build.cmd" <<EOF
@echo off
call "$(cygpath -w "$DEVCMD")" -arch=amd64 -host_arch=amd64 -no_logo >nul || exit 9
pushd "$WORK_WIN" || exit 8
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS service-peer.c /Fe:service-peer.exe /link ws2_32.lib || exit 7
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS dbgcap.c /Fe:dbgcap.exe || exit 6
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS kobjcount.c /Fe:kobjcount.exe || exit 5
popd
EOF

cmd.exe /c "$WORK_WIN\\build.cmd" || {
    echo "M6 tool build failed" >&2
    exit 6
}
for name in service-peer dbgcap kobjcount; do
  cp "$WORK/$name.exe" "$OUT_DIR/$name.exe"
  printf '%-18s %s\n' "$name.exe" "$(sha256sum "$OUT_DIR/$name.exe" | cut -c1-32)"
done
echo "built into $OUT_DIR"
