#!/usr/bin/env bash
# Stage the M1 risk-spike package into this card's private guest namespace
# (C:\ProgramData\hermes-lc\m1spike). Touches nothing else on the guest: the
# shipping UMDF\HtsVsp device and COM3 are never addressed.
#
#   ./stage-m1-spike.sh
#
# Builds staged here are the ones cargo-wdk packaged (release profile, amd64):
#   rust/spikes/target/x86_64-pc-windows-msvc/release/umdf_probe_package/
set -eu
REPO='/c/Users/markr/localdocs/git/gitHub/VirtualSerial'
PKG="$REPO/rust/spikes/target/x86_64-pc-windows-msvc/release/umdf_probe_package"
CLIENT="$REPO/rust/spikes/target/release/spike-client.exe"
DEVCON="/c/Program Files (x86)/Windows Kits/10/Tools/x64/devcon.exe"
BASE='//192.168.1.33/C$/ProgramData/hermes-lc/m1spike'

[ -f "$PKG/umdf_probe.dll" ] || { echo "no package at $PKG (run cargo wdk build --target-arch amd64 --profile release)"; exit 2; }
[ -f "$CLIENT" ] || { echo "no spike-client at $CLIENT (run cargo build -p spike-client --release)"; exit 2; }

mkdir -p "$BASE"
cp "$PKG/umdf_probe.dll" "$PKG/umdf_probe.inf" "$PKG/umdf_probe.cat" \
   "$PKG/WDRLocalTestCert.cer" "$BASE/"
cp "$CLIENT" "$BASE/spike-client-$(sha256sum "$CLIENT" | cut -c1-8).exe"
cp "$DEVCON" "$BASE/devcon.exe"

# Result and log files from a previous run must not be mistaken for this one.
rm -f "$BASE/spike-result.json" "$BASE/../m1spike.log" "$BASE/../m1spike.exit" \
      "$BASE/../m1spike.start" 2>/dev/null || true

echo '--- staged ---'
for f in "$BASE"/umdf_probe.dll "$BASE"/umdf_probe.inf "$BASE"/umdf_probe.cat \
         "$BASE"/WDRLocalTestCert.cer "$BASE"/spike-client.exe "$BASE"/devcon.exe; do
  printf '%-24s %8s bytes  sha256=%s\n' "$(basename "$f")" "$(stat -c %s "$f")" \
    "$(sha256sum "$f" | cut -d' ' -f1 | cut -c1-16)"
done
