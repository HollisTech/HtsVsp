#!/usr/bin/env bash
# Run a PowerShell payload on the w11test DUT with no interactive desktop.
# Same mechanism as scripts/dut-smoke/Invoke-Guest.ps1 (SMB copy + a LocalSystem
# demand-start service wrapping hermes-onboard.exe -> boot.cmd), reimplemented
# in bash so it can be driven from an unattended shell.
#
#   ./run-dut.sh <local-payload.ps1> <name> [timeout-s]
set -u
PAYLOAD="$1"
NAME="${2:-probe}"
TMO="${3:-600}"
DUT='192.168.1.33'
SHARE="//192.168.1.33/C\$/ProgramData/hermes-smoke"
SVC='hermes-smoke'

[ -f "$PAYLOAD" ] || { echo "payload not found: $PAYLOAD"; exit 2; }

cp "$PAYLOAD" "$SHARE/$NAME.ps1" || exit 3
rm -f "$SHARE/$NAME.log" "$SHARE/$NAME.exit" "$SHARE/$NAME.start"

printf '@echo off\r\necho started %%DATE%% %%TIME%% > "C:\\ProgramData\\hermes-smoke\\%s.start"\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File "C:\\ProgramData\\hermes-smoke\\%s.ps1" >> "C:\\ProgramData\\hermes-smoke\\%s.log" 2>&1\r\necho ExitCode=%%ERRORLEVEL%% > "C:\\ProgramData\\hermes-smoke\\%s.exit"\r\n' \
  "$NAME" "$NAME" "$NAME" "$NAME" > "$SHARE/boot.cmd"

sc.exe "\\\\$DUT" delete "$SVC" >/dev/null 2>&1
sleep 1
echo "--- create ---"
sc.exe "\\\\$DUT" create "$SVC" "binPath=" 'C:\ProgramData\hermes-smoke\hermes-onboard.exe' "type=" own "start=" demand "obj=" LocalSystem
echo "--- start ---"
sc.exe "\\\\$DUT" start "$SVC"

START=$(date +%s)
while :; do
  if [ -f "$SHARE/$NAME.exit" ]; then break; fi
  NOW=$(date +%s); EL=$((NOW-START))
  if [ "$EL" -ge "$TMO" ]; then echo "TIMEOUT after ${EL}s"; break; fi
  sleep 3
done
echo "--- guest wall clock: $(( $(date +%s) - START ))s ---"
[ -f "$SHARE/$NAME.exit" ] && echo "exit marker: $(tr -d '\r\n' < "$SHARE/$NAME.exit")"

echo "--- guest log ---"
if [ -f "$SHARE/$NAME.log" ]; then cat "$SHARE/$NAME.log"; else echo "(no log)"; fi

echo "--- teardown ---"
sc.exe "\\\\$DUT" stop "$SVC" >/dev/null 2>&1
sleep 2
sc.exe "\\\\$DUT" delete "$SVC" >/dev/null 2>&1
echo done
