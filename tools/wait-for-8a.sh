#!/usr/bin/env bash
# wait-for-8a.sh [serial] — keep the nox-rs chrome pointed at the Pixel 8a.
#
#   WAIT_SECS=1800   how long to supervise
#   LOG=...          log file
#
# The 8a on this machine flaps: it enumerates, then drops 2-3 s later
# (usb 4-4, error -71 during address assignment, "unable to enumerate").
# So a single sighting is not enough — a device must survive STABLE_HITS
# consecutive polls before it is treated as usable. Once launched, if the
# device drops again the chrome is left alone (a dead scrcpy is better than
# a relaunch storm) and re-attached when the phone next stays up.
#
# It only ever signals our own nox-rs / scrcpy binaries. When the 8a is not
# present it touches nothing.
set -u

LOG="${LOG:-/tmp/nox-8a-watch.log}"
WANT="${1:-}"
WAIT_SECS="${WAIT_SECS:-1800}"
STABLE_HITS="${STABLE_HITS:-4}"   # 4 polls x 2 s = 8 s of continuous presence
DEADLINE=$(( $(date +%s) + WAIT_SECS ))

log() { printf '%s %s\n' "$(date +%H:%M:%S)" "$*" >>"$LOG"; }

current_serial() {
  local args pid
  pid=$(pgrep -f 'target/release/nox-rs' | head -1) || return 1
  [ -n "${pid:-}" ] || return 1
  args=$(tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null) || return 1
  case "$args" in
    *nox-rs*) : ;;
    *) return 1 ;;
  esac
  # scrcpy argv carries the serial; read it from the child instead
  local cpid
  cpid=$(pgrep -f 'scrcpy-linux-x86_64.*-s ' | head -1) || return 1
  [ -n "${cpid:-}" ] || return 1
  tr '\0' ' ' <"/proc/$cpid/cmdline" 2>/dev/null | sed -n 's/.*-s \([^ ]*\).*/\1/p'
}

launch() {
  local serial="$1"
  pkill -f 'target/release/nox-rs' 2>/dev/null
  pkill -f 'scrcpy-linux-x86_64' 2>/dev/null
  sleep 1
  cd /home/user/nox-rs || { log "repo missing"; exit 1; }
  setsid env DISPLAY=:0 NOX_SERIAL="$serial" \
    nohup ./target/release/nox-rs >>/tmp/nox-rs.log 2>&1 &
  log "launched: NOX_SERIAL=$serial (pid $!)"
}

log "supervising for Pixel 8a (${WAIT_SECS}s, needs ${STABLE_HITS} stable polls)"
hits=0
seen_serial=""
launched_for=""

while [ "$(date +%s)" -lt "$DEADLINE" ]; do
  listing=$(timeout 5 adb devices 2>/dev/null || true)
  found=""

  while read -r serial state _; do
    [ -z "${serial:-}" ] && continue
    [ "$serial" = "List" ] && continue
    if [ "$state" = "unauthorized" ]; then
      log "$serial connected but UNAUTHORIZED - tap Allow on the phone"
      continue
    fi
    [ "$state" = "device" ] || continue

    if [ -n "$WANT" ]; then
      [ "$serial" = "$WANT" ] && found="$serial"
    else
      model=$(timeout 5 adb -s "$serial" shell getprop ro.product.model 2>/dev/null | tr -d '\r')
      [ "$model" = "Pixel 8a" ] && found="$serial"
    fi
  done <<<"$listing"

  if [ -n "$found" ] && [ "$found" = "$seen_serial" ]; then
    hits=$((hits + 1))
  elif [ -n "$found" ]; then
    seen_serial="$found"
    hits=1
    log "sighting $found (needs $STABLE_HITS polls)"
  else
    if [ -n "$seen_serial" ] && [ "$hits" -gt 0 ]; then
      log "$seen_serial vanished after $hits poll(s) - still flapping"
    fi
    seen_serial=""
    hits=0
  fi

  if [ -n "$found" ] && [ "$hits" -ge "$STABLE_HITS" ] && [ "$launched_for" != "$found" ]; then
    log "stable for $((hits * 2))s - attaching chrome"
    launch "$found"
    launched_for="$found"
    hits=0
  fi

  # chrome died while the phone is fine? put it back
  if [ -n "$found" ] && [ -n "$launched_for" ] && ! pgrep -f 'target/release/nox-rs' >/dev/null; then
    log "chrome is gone but $found is up - relaunching"
    launch "$found"
  fi

  # phone gone after we attached: reset so we re-attach when it settles
  if [ -z "$found" ] && [ -n "$launched_for" ]; then
    log "$launched_for dropped; chrome left as-is, will re-attach when it holds"
    launched_for=""
  fi

  sleep 2
done

log "supervisor finished"
