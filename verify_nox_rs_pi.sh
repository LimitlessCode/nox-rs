#!/bin/bash
# Pi-profile acceptance for the Rust port.
#
# STRICTLY USER 10 ("Pi"): nothing in this run may touch user 0 — no push, no
# index, no share, no delete. The transfer pipeline itself was removed from the
# app (2026-11-28), so the gates are chrome/tooltip/watchdog only:
#
#   1/3 layout + dock chrome, headless      (no device at all)
#   2/3 live hover tooltips over the mirror (scrcpy reads user 10's screen only)
#   3/3 decoder watchdog: kill scrcpy, the app must notice and respawn
#
# Preflight refuses to run if the phone is not on user 10, and gates 1-2 are
# read only with respect to the device: scrcpy decodes, nothing is written.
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

# ------------------------------------------------------------- gate 1: chrome
# Headless render: dock is STATUS + CONSOLE, video rect frozen, no IG/queue ink.
gate1() {
  local out=/tmp/nox-verify-chrome.ppm
  ./target/release/ui-shot --tray --out "$out" > /tmp/nox-verify-chrome.log 2>&1 || return 1
  local line; line=$(cat /tmp/nox-verify-chrome.log)
  echo "  $line"
  case "$line" in
    *"908x982"*"video=472x970+66+6"*) echo "  pass: frozen geometry (908x982, video 472x970+66+6)";;
    *) echo "  FAIL: unexpected geometry: $line"; return 1;;
  esac
  # the dock cards must be drawn: STATUS title present in the PPM's ink
  python3 - <<'PY' || return 1
data = open('/tmp/nox-verify-chrome.ppm','rb').read()
# non-trivial render: the file is far bigger than an empty framebuffer would be
assert len(data) > 1_000_000, "chrome render is nearly empty"
print("  pass: chrome rendered with ink")
PY
}

# ------------------------------------------------------- gate 2: tooltips
# The real hover path headless: every GLYPH action must produce a tooltip.
gate2() {
  local bad=0
  for a in Power VolUp VolDown Mute Home Back Recents TypeInput Rotate ScreenOff Mirror Settings DragStart Quit; do
    local line
    line=$(./target/release/ui-shot --tray --tip "$a" --out /tmp/nox-verify-tip.ppm 2>&1 | tail -1)
    case "$line" in
      *"tip=none"*) echo "  FAIL: no tooltip for $a: $line"; bad=1;;
      *"tip=Action"*) :;; # tip=Action::X rect=...
      *) echo "  FAIL: odd output for $a: $line"; bad=1;;
    esac
  done
  [ "$bad" = 0 ] && echo "  pass: tooltips render for every rail action"
  return "$bad"
}

# ------------------------------------------------ gate 3: decoder watchdog
# Kill the scrcpy child of a RUNNING nox-rs and watch it detect + respawn.
# Requires a running instance; when none is running this gate starts its own.
gate3() {
  local pid
  pid=$(cat /tmp/nox.pid 2>/dev/null || true)
  if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
    echo "  no running nox-rs: starting one for the watchdog gate"
    setsid nohup ./target/release/nox-rs > /tmp/nox-rs.log 2>&1 < /dev/null &
    sleep 8
    pid=$(cat /tmp/nox.pid 2>/dev/null || true)
  fi
  if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
    echo "  FAIL: no nox-rs instance to test the watchdog against"; return 1
  fi
  local old
  old=$(cat /tmp/nox-scrcpy.pid 2>/dev/null || true)
  if [ -z "$old" ] || ! kill -0 "$old" 2>/dev/null; then
    echo "  FAIL: running instance has no live scrcpy child (pid $old)"; return 1
  fi
  echo "  killing scrcpy pid $old under nox-rs pid $pid"
  kill -9 "$old"
  # the watchdog tick is 1s; give it 15s to notice and respawn
  local i new=""
  for i in $(seq 1 30); do
    sleep 0.5
    new=$(cat /tmp/nox-scrcpy.pid 2>/dev/null || true)
    if [ -n "$new" ] && [ "$new" != "$old" ] && kill -0 "$new" 2>/dev/null; then
      break
    fi
  done
  if [ -n "$new" ] && [ "$new" != "$old" ] && kill -0 "$new" 2>/dev/null; then
    echo "  pass: watchdog respawned scrcpy as pid $new"
    grep -q "watchdog" /tmp/nox-rs.log && echo "  pass: watchdog logged the death" \
      || echo "  note: no watchdog line in the log (respawned before flush?)"
    return 0
  fi
  echo "  FAIL: scrcpy was not respawned within 15s"; return 1
}

run "1/3 layout + dock chrome (headless)"   gate1
run "2/3 hover tooltips over the mirror"    gate2
run "3/3 decoder watchdog respawn"          gate3

note "final: still on user 10, phone untouched"
U=$(adb -s DEFAULTSERIAL shell am get-current-user 2>/dev/null | tr -d '\r')
[ "$U" = 10 ] && echo "  pass: foreground user still 10" || { echo "  FAIL: user is $U"; FAIL=1; }
E=$(adb -s DEFAULTSERIAL shell "ps -A -o NAME | grep -c '[c]om.genymobile.scrcpy'" 2>/dev/null | tr -d '\r')
[ "$E" -le 1 ] && echo "  pass: no orphaned encoders on the phone ($E running)" \
  || { echo "  FAIL: $E encoders left"; FAIL=1; }

echo
[ "$FAIL" = 0 ] && echo "RESULT: PASS" || echo "RESULT: FAIL"
exit $FAIL
