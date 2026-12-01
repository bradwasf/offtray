#!/usr/bin/env bash
# Idle footprint of the built app with its bundled real server (demo data).
#
#   apps/desktop/scripts/footprint.sh --app PATH/Offtray.app [--visible] [--idle SECONDS]
#
# Runs `--smoke-test --smoke-hold` (all checks first, so both demo accounts
# are synced and the inbox is loaded), waits until the hold starts, lets the
# app idle for --idle seconds (default 300), then samples with
#   top -l 4 -s 30 -stats pid,command,cpu,mem,idlew   (MEM = physical footprint)
#   ps -o pid,rss,time
# for the app, its server and the WebKit helper processes it started (the
# WebKit processes that did not exist before the launch and started within
# 60 s of it). --visible shows
# the main window (on the inbox) during the hold. The app quits by itself.
set -euo pipefail
app=""
visible=""
idle=300
while [ $# -gt 0 ]; do
  case "$1" in
    --app) app="${2:?}"; shift ;;
    --visible) visible="--smoke-visible" ;;
    --idle) idle="${2:?}"; shift ;;
    *) echo "footprint: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done
exe="$app/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/offtray-footprint.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
webkit() { ps -axo pid=,comm= | awk '/com\.apple\.WebKit/ {print $1}' | sort -n; }
webkit >"$tmp/before"
hold=$((idle + 150))
# shellcheck disable=SC2086
"$exe" --smoke-test --smoke-hold "$hold" $visible >"$tmp/result.json" 2>"$tmp/err.log" &
pid=$!
until grep -q "SMOKE-HOLD" "$tmp/err.log" 2>/dev/null; do
  kill -0 "$pid" 2>/dev/null || { echo "footprint: the app exited before the hold" >&2; cat "$tmp/result.json" >&2; exit 1; }
  sleep 1
done
echo "hold started ($(grep SMOKE-HOLD "$tmp/err.log")); idling ${idle}s"
sleep "$idle"
server="$(pgrep -P "$pid" -x offtray-server || true)"
webkit >"$tmp/after"
# New WebKit processes that started within 60 s of the app (others, e.g. a
# browser test run started meanwhile, are not the app's).
start_of() { date -j -f '%a %b %d %T %Y' "$(ps -o lstart= -p "$1" | sed 's/  */ /g')" +%s 2>/dev/null || echo 0; }
app_start="$(start_of "$pid")"
helpers=""
for p in $(comm -13 "$tmp/before" "$tmp/after"); do
  s="$(start_of "$p")"
  if [ "$s" -ge "$app_start" ] && [ "$s" -le $((app_start + 60)) ]; then helpers+="$p "; fi
done
pids="$pid $server $helpers"
args=()
for p in $pids; do args+=(-pid "$p"); done
echo "== top (4 samples, 30 s apart; the first sample's CPU is not meaningful)"
top -l 4 -s 30 -stats pid,command,cpu,mem,idlew "${args[@]}" | awk '/^PID/ {n++} n>=1'
echo "== ps"
ps -o pid=,rss=,time=,comm= -p "$(echo $pids | tr ' ' ',')" | sed -E 's#/.*/##'
wait "$pid" || true
node -e 'const r=require(process.argv[1]); console.log(`smoke result after hold: ${r.result} (${r.passed} passed, ${r.failed} failed)`)' "$tmp/result.json"
