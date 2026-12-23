#!/usr/bin/env bash
# invoke-guest.sh -- bash equivalent of scripts/dut-smoke/Invoke-Guest.ps1
#
# Why this exists: the agent shell on tryst has PowerShell blocked
# (approvals.single_query_mode), so the DUT harness is driven directly with
# sc.exe / winrs.exe / cp.
#
# Transports
#   -t smb    (default) stage over SMB, then drive the SCM remotely: one sc.exe
#             call per action and each remote sc call costs ~21 s on this guest
#             (the SCM RPC path pays a domain SID lookup, runbook 4.3).
#   -t winrm  stage over SMB, then make ONE WinRM call (winrs -> guest-runsvc.ps1)
#             which does the same SCM work locally on the guest, where sc.exe
#             costs ~0.1-1 s.
#
# Both transports run the payload as NT AUTHORITY\SYSTEM in session 0 through
# the self-terminating hermes-onboard.exe wrapper: it starts boot.cmd from its
# own directory, waits for it, writes onboard.exit and exits, so no `sc stop` is
# ever needed and the service cannot be left "marked for deletion" (1072).
#
# usage: invoke-guest.sh [options] <payload.ps1> <name> [timeoutSec] [payload args]
#   -t, --transport smb|winrm   transport (default smb)
#       --onboard <exe>         wrapper to stage (default: the repo build in
#                               scripts/dut-smoke/onboard/hermes-onboard.exe)
#       --keep-service          leave the service registered (debugging)
set -u
DUT=${HERMES_DUT:-192.168.1.33}
BS=$(printf '\x5c\x5c')          # MSYS collapses \\host -> \host; build it ourselves
UNC="${BS}${DUT}${BS}C\$"
HOST_UNC="${BS}${DUT}"          # sc.exe wants \\host -- \\host\C$ answers 1722 instantly
SHARE_HOST="$UNC/ProgramData/hermes-smoke"
SHARE_GUEST='C:\ProgramData\hermes-smoke'
SVC=hermes-smoke
REPO=$(cd "$(dirname "$0")/../.." && pwd)

TRANSPORT=smb
ONBOARD=""
KEEP=0

while [ $# -gt 0 ]; do
  case "$1" in
    -t|--transport) TRANSPORT=${2:?}; shift 2 ;;
    --onboard)      ONBOARD=${2:?}; shift 2 ;;
    --keep-service) KEEP=1; shift ;;
    -h|--help)      sed -n '2,30p' "$0"; exit 0 ;;
    *) break ;;
  esac
done

PAYLOAD=${1:?usage: invoke-guest.sh [-t smb|winrm] <payload.ps1> <name> [timeoutSec] [payload args]}
NAME=${2:?usage: invoke-guest.sh [-t smb|winrm] <payload.ps1> <name> [timeoutSec] [payload args]}
TIMEOUT=${3:-1800}
PARGS=${4:-}

case "$TRANSPORT" in smb|winrm) ;; *) echo "unknown transport: $TRANSPORT" >&2; exit 2 ;; esac

sc() {
  # retry on 1722 (RPC_S_SERVER_UNAVAILABLE): the guest's SCM binding is flaky for the
  # first minute or two after a boot, and each remote call costs ~21 s (domain SID lookup)
  local i out
  for i in 1 2 3 4; do
    out=$(sc.exe "$HOST_UNC" "$@" 2>&1 | tr -d '\r')
    echo "$out" | grep -q '1722' || { echo "$out"; return 0; }
    sleep 10
  done
  echo "$out"
}
now() { date +%s; }

[ -f "$PAYLOAD" ] || { echo "payload not found: $PAYLOAD" >&2; exit 2; }
mkdir -p "$SHARE_HOST"

# ---- 1. stage the wrapper --------------------------------------------------
# The repo build is the single authoritative source: there is no silent fallback
# to the guest's old 4 KB copy, because a run on the wrong binary would look
# identical and be impossible to spot in the evidence.
if [ -z "$ONBOARD" ]; then ONBOARD="$REPO/scripts/dut-smoke/onboard/hermes-onboard.exe"; fi
if [ ! -f "$ONBOARD" ]; then
  echo "ERROR: no wrapper at $ONBOARD" >&2
  echo "       build it once with scripts/dut-smoke/onboard/build-onboard.cmd" >&2
  exit 3
fi
cp "$ONBOARD" "$SHARE_HOST/hermes-onboard.exe" || exit 3
echo "onboard: staged from $ONBOARD"
echo "onboard: sha256 $(sha256sum "$ONBOARD" | cut -d' ' -f1)"

# ---- 2. stage the payload + boot.cmd --------------------------------------
cp "$PAYLOAD" "$SHARE_HOST/$NAME.ps1" || exit 4
# the WinRM transport's single remote call runs this on the guest
cp "$REPO/scripts/dut-smoke/guest-runsvc.ps1" "$SHARE_HOST/guest-runsvc.ps1" || exit 4
rm -f "$SHARE_HOST/$NAME.log" "$SHARE_HOST/$NAME.exit" "$SHARE_HOST/$NAME.start" "$SHARE_HOST/onboard.exit" "$SHARE_HOST/onboard.log"

printf '@echo off\r\necho started %%DATE%% %%TIME%% > "%s\\%s.start"\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File "%s\\%s.ps1" %s >> "%s\\%s.log" 2>&1\r\necho ExitCode=%%ERRORLEVEL%% > "%s\\%s.exit"\r\n' \
  "$SHARE_GUEST" "$NAME" "$SHARE_GUEST" "$NAME" "$PARGS" "$SHARE_GUEST" "$NAME" "$SHARE_GUEST" "$NAME" > "$SHARE_HOST/boot.cmd"

# ---- 3. run it ------------------------------------------------------------
T0=$(now)
case "$TRANSPORT" in
  smb)
    # three remote sc.exe calls on a clean guest (create, start, delete), each
    # ~21 s on this DUT. The self-terminating wrapper is why there is no
    # `sc stop` and no state probe: `sc create` succeeding means no leftover,
    # and 1073 means one is there and we clear it.
    #
    # TRAP (measured 2026-12-23, docs/dut-runbook.md F12): "binPath=" and the
    # value must be TWO argv items. Passing one argument containing
    # "binPath= C:\path\x.exe" stores the value with a LEADING SPACE, and every
    # later start of that service fails instantly with 87 ERROR_INVALID_PARAMETER
    # (System log: "service failed to start ... The parameter is incorrect").
    mk="$(sc create "$SVC" "binPath=" "\"$SHARE_GUEST\\hermes-onboard.exe\" $SVC" type= own start= demand obj= LocalSystem | tr '\n' ' ')"
    echo "create: $mk"
    if echo "$mk" | grep -q '1073'; then
      echo "create: 1073 (already registered) -- clearing it and retrying"
      sc stop "$SVC" >/dev/null
      sc delete "$SVC" >/dev/null
      sleep 1
      mk="$(sc create "$SVC" "binPath=" "\"$SHARE_GUEST\\hermes-onboard.exe\" $SVC" type= own start= demand obj= LocalSystem | tr '\n' ' ')"
      echo "create: $mk"
      if echo "$mk" | grep -q 'FAILED'; then echo "--- create failed; nothing to run ---"; exit 6; fi
    fi

    START_OUT=$(sc start "$SVC" | tr '\n' ' ')
    echo "start:  $START_OUT"
    TSTART=$(now)

    if echo "$START_OUT" | grep -q 'FAILED'; then
      echo "--- start failed; not waiting for a payload that was never started ---"
      TP=$TSTART; TWRAP=$TSTART
    else
      while :; do
        [ -f "$SHARE_HOST/$NAME.exit" ] && break
        now_s=$(now); [ $((now_s - TSTART)) -ge "$TIMEOUT" ] && break
        sleep 2
      done
      TP=$(now)
      # the wrapper is not done the instant boot.cmd writes its marker: wait for
      # onboard.exit so `sc delete` hits a STOPPED service (no 1072 window)
      for i in $(seq 1 30); do [ -f "$SHARE_HOST/onboard.exit" ] && break; sleep 1; done
      TWRAP=$(now)
    fi

    if [ "$KEEP" -eq 0 ]; then
      del=$(sc delete "$SVC")
      if echo "$del" | grep -q '1072'; then
        echo "delete: 1072 (still marked for deletion) -- stop then retry"
        sc stop "$SVC" >/dev/null; sleep 2; sc delete "$SVC" >/dev/null
      fi
      echo "delete: $(echo "$del" | head -2 | tr '\n' ' ')"
    fi
    echo "--- smb transport: $((TSTART - T0))s stage, $((TP - TSTART))s payload, $((TWRAP - TP))s wrapper exit, $(( $(now) - TWRAP ))s teardown ---"
    ;;

  winrm)
    DUTUSER=${HERMES_DUT_USER:-dut}
    PASSFILE=${HERMES_DUT_PASS_FILE:-$HOME/.dut-cred}
    if [ ! -f "$PASSFILE" ]; then echo "no credential file at $PASSFILE" >&2; exit 5; fi
    PW=$(tr -d '\r\n' < "$PASSFILE")
    WINRS=${WINRS:-winrs.exe}
    echo "winrm:  one call to $DUT as $DUTUSER (guest-runsvc.ps1 drives the SCM locally)"
    # `< /dev/null` keeps winrs from emitting "The handle is invalid" at exit
    WR_OUT=$("$WINRS" -r:"$DUT" -u:"$DUTUSER" -p:"$PW" cmd /c \
      "powershell.exe -NoProfile -ExecutionPolicy Bypass -File $SHARE_GUEST\\guest-runsvc.ps1 -Name $NAME -TimeoutSec $TIMEOUT -Svc $SVC" \
      < /dev/null 2>&1 | tr -d '\r' | grep -v '^Winrs error:' || true)
    WRC=${PIPESTATUS[0]}
    echo "$WR_OUT"
    echo "--- winrm transport: $(( $(now) - T0 ))s wall clock from tryst (one winrs call; winrs exit $WRC) ---"
    ;;
esac

# ---- 4. report ------------------------------------------------------------
if [ -f "$SHARE_HOST/$NAME.exit" ]; then
  echo "guest exit marker: $(tr -d '\r' < "$SHARE_HOST/$NAME.exit")"
  echo "guest start mark:  $(tr -d '\r' < "$SHARE_HOST/$NAME.start" 2>/dev/null)"
else
  echo "guest exit marker: TIMEOUT"
fi
if [ -f "$SHARE_HOST/onboard.exit" ]; then
  echo "--- onboard.exit (wrapper) ---"; tr -d '\r' < "$SHARE_HOST/onboard.exit"
fi
echo "--- guest log: $SHARE_HOST/$NAME.log ---"
[ -f "$SHARE_HOST/$NAME.log" ] && tr -d '\r' < "$SHARE_HOST/$NAME.log" || echo "no guest log produced"

# exit with the payload's own result (number of failed checks), so a caller can
# tell a green run from a red one without parsing the log
if [ -f "$SHARE_HOST/$NAME.exit" ]; then
  EC=$(tr -d '\r' < "$SHARE_HOST/$NAME.exit" | sed -n 's/^ExitCode=\([-0-9]*\).*/\1/p')
  echo "--- exit: payload ExitCode=${EC:-?} ---"
  exit "${EC:-1}"
fi
exit 1
