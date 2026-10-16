#!/bin/bash
# Pi-profile acceptance for the Rust port.
#
# STRICTLY USER 10 ("Pi"): nothing in this run may touch user 0 — no push, no
# index, no share, no delete. That rules out the device-write gates in
# /tmp/verify_nox_rs.sh (xfer-selftest and the drag gate both write to user 0's
# MediaStore, the only shell-writable volume on this phone), so this runner
# covers what a Pi-only session can actually prove:
#
#   1/2 layout + tray chrome, headless      (no device at all)
#   2/2 live hover tooltips over the mirror (scrcpy reads user 10's screen only)
#
# Preflight refuses to run if the phone is not on user 10, and the run is read
# only with respect to the device: scrcpy decodes, nothing is written.
#
#   RESULT: PASS / FAIL
set -u
export DISPLAY=${DISPLAY:-:0}
export NOX_XFER_USER=10          # any transfer this session stays inside Pi
cd /home/user/nox-rs
FAIL=0
run() {
  local name="$1"; shift
  echo; echo "################ $name"
  if "$@"; then echo "### $name: PASS"; else echo "### $name: FAIL"; FAIL=1; fi
}
note() { echo "-- $*"; }

note "0. the phone must be on user 10 (Pi) and stay there"
U=$(adb -s DEFAULTSERIAL shell am get-current-user 2>/dev/null | tr -d '\r')
if [ "$U" = 10 ]; then
  echo "  pass: foreground user is 10"
else
  echo "  FAIL: foreground user is '$U', not 10 — this session is Pi-only."
  echo "        switch with: adb -s DEFAULTSERIAL shell am switch-user 10"
  echo; echo "RESULT: FAIL"; exit 1
fi
echo "  note: user 0 is not touched by this run; NOX_XFER_USER=10"

run "1/2 layout + tray chrome (headless)"   bash /tmp/v3_ui.sh
run "2/2 hover tooltips over the mirror"    bash /tmp/v2_tip.sh

note "final: still on user 10, phone untouched"
U=$(adb -s DEFAULTSERIAL shell am get-current-user 2>/dev/null | tr -d '\r')
[ "$U" = 10 ] && echo "  pass: foreground user still 10" || { echo "  FAIL: user is $U"; FAIL=1; }
E=$(adb -s DEFAULTSERIAL shell "ps -A -o NAME | grep -c '[c]om.genymobile.scrcpy'" 2>/dev/null | tr -d '\r')
[ "$E" = 0 ] && echo "  pass: no encoder left running on the phone" \
  || { echo "  FAIL: $E encoders left"; FAIL=1; }

echo
[ "$FAIL" = 0 ] && echo "RESULT: PASS" || echo "RESULT: FAIL"
exit $FAIL
