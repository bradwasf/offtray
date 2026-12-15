#!/usr/bin/env bash
# Client mode end to end against a second, headless, real offtray-server.
#
#   apps/desktop/scripts/test-client-mode.sh --server PATH (--app PATH/Offtray.app | --binary PATH) [--out FILE]
#
#   --server PATH   the real offtray-server binary for the headless server
#                   (and, with --binary, the app's host-mode server too)
#   --app PATH      a built Offtray.app (its bundled server is the local one)
#   --binary PATH   a debug app binary instead (target/debug/offtray-desktop);
#                   OFFTRAY_DEV_SERVER is pointed at --server
#   --out FILE      where to write the app's JSON result (default: stdout only)
#
# 1. A headless server in a temporary directory: `init --key-files --demo`,
#    `run` on 127.0.0.1:<free port>. The owner is enrolled through the API
#    with the setup code it printed, so the server shows its sign-in screen
#    to new devices; then `setup-code` mints a pairing code.
# 2. The app runs `--smoke-test --smoke-profile client --smoke-remote
#    http://127.0.0.1:<port>`; the pairing code goes to its stdin. (Plain
#    HTTP is what the app accepts for loopback addresses; the HTTPS path is
#    step 3.)
# 3. `cargo test --test real_server` (desktop core): the same meta check
#    against the real server's built-in HTTPS listener with a CA generated at
#    runtime and passed to the verifier as an extra root. The webview itself
#    cannot be pointed at that origin: it trusts only the system trust store,
#    and this script never modifies it.
#
# Codes, cookies and keys never reach this script's output; the temporary
# directory (data, key files, logs, cookie jar) is deleted at the end and
# the server is stopped.
set -euo pipefail
set +x

here="$(cd "$(dirname "$0")/.." && pwd)"
server=""
app=""
binary=""
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="${2:?}"; shift ;;
    --app) app="${2:?}"; shift ;;
    --binary) binary="${2:?}"; shift ;;
    --out) out="${2:?}"; shift ;;
    *) echo "test-client-mode: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done
[ -x "$server" ] || { echo "test-client-mode: --server must be an executable" >&2; exit 64; }
if [ -n "$app" ]; then
  exe="$app/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")"
elif [ -n "$binary" ]; then
  exe="$binary"
  export OFFTRAY_DEV_SERVER="$server"
else
  echo "test-client-mode: --app or --binary is required" >&2; exit 64
fi

tmp="$(mktemp -d "${TMPDIR:-/tmp}/offtray-client-test.XXXXXX")"
pid=""
cleanup() {
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
    kill -TERM "$pid" 2>/dev/null || true
    for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    kill -KILL "$pid" 2>/dev/null || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
origin="http://127.0.0.1:$port"
# Synthetic demo traffic stays on this host, even with a proxy configured.
request_local() {
  curl --disable --noproxy 127.0.0.1 --connect-timeout 2 --max-time 10 "$@"
}
"$server" init --data-dir "$tmp/data" --key-files --demo --listen "127.0.0.1:$port" >/dev/null 2>&1
"$server" run --data-dir "$tmp/data" >/dev/null 2>"$tmp/server.log" &
pid=$!
for _ in $(seq 1 100); do
  request_local -sf "$origin/api/v1/meta" >/dev/null 2>&1 && break
  sleep 0.1
done
request_local -sf "$origin/api/v1/meta" >/dev/null || { echo "test-client-mode: the headless server did not start" >&2; exit 1; }
echo "==> headless server on $origin (demo, key files in a temporary directory)"

# Owner enrolment with the console's setup code (never printed).
code=""
for _ in $(seq 1 100); do
  # Without a terminal the server writes the code to <data>/setup-code.txt
  # (0600) instead of printing it; older builds printed it to stderr.
  code="$(cat "$tmp/data/setup-code.txt" "$tmp/server.log" 2>/dev/null | grep -oE 'Owner setup code: [A-Z0-9-]+' | awk 'NR==1 {print $4}' || true)"
  [ -n "$code" ] && break
  sleep 0.1
done
[ -n "$code" ] || { echo "test-client-mode: no setup code in the server log" >&2; exit 1; }
status="$(printf '{"code":"%s","deviceName":"Test harness"}' "$code" | request_local -s -o "$tmp/enroll.json" -w '%{http_code}' \
  -c "$tmp/jar" -H "Origin: $origin" -H 'Content-Type: application/json' --data-binary @- "$origin/api/v1/auth/enroll")"
unset code
[ "$status" = 200 ] || { echo "test-client-mode: owner enrolment answered $status" >&2; exit 1; }
# The owner finishes the first-device setup the UI asks for on a headless
# server (recovery codes), so other devices land in the inbox. The codes are
# written to the temporary directory only and never shown.
token="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["csrfToken"])' "$tmp/enroll.json")"
# Feed the session token over stdin so it never appears in a process listing.
status="$(printf 'X-CSRF-Token: %s\n' "$token" | request_local -s -o "$tmp/recovery.json" -w '%{http_code}' \
  -X POST -b "$tmp/jar" -H "Origin: $origin" -H @- "$origin/api/v1/auth/recovery-codes")"
unset token
case "$status" in 2??) ;; *) echo "test-client-mode: generating recovery codes answered $status" >&2; exit 1 ;; esac
echo "==> owner enrolled and recovery codes generated through the API (setup: ready)"

pairing="$( { "$server" setup-code --data-dir "$tmp/data" 2>&1; cat "$tmp/data/setup-code.txt" 2>/dev/null; } | grep -oE 'Pairing code: [A-Z0-9-]+' | awk 'NR==1 {print $3}' || true)"
[ -n "$pairing" ] || { echo "test-client-mode: setup-code printed no pairing code" >&2; exit 1; }
echo "==> pairing code minted with offtray-server setup-code (not shown)"

echo "==> app: --smoke-test --smoke-profile client"
result="$tmp/client.json"
set +e
printf '%s\n' "$pairing" | "$exe" --smoke-test --smoke-profile client --smoke-remote "$origin" >"$result" 2>"$tmp/app.log"
rc=$?
set -e
unset pairing
[ -n "$out" ] && cp "$result" "$out"
python3 - "$result" <<'EOF'
import json, sys
d = json.load(open(sys.argv[1]))
print(f"client profile: {d['result']} ({d.get('passed')} passed, {d.get('failed')} failed, {d.get('durationMs')} ms, sandboxed {d.get('sandboxed')})")
for c in d.get("checks", []):
    if c["name"].startswith("client.") or not c["ok"]:
        print(("  ok   " if c["ok"] else "  FAIL ") + c["name"] + (": " + c["detail"][:200] if c.get("detail") else ""))
EOF

echo "==> HTTPS: meta check against the real server's TLS listener (runtime CA)"
set +e
(cd "$here/src-tauri" && OFFTRAY_REAL_SERVER="$server" cargo test --quiet -p offtray-desktop-core --test real_server 2>&1) >"$tmp/tls.log"
tls=$?
set -e
grep -E 'test result|panicked|FAILED' "$tmp/tls.log" || true

if [ "$rc" = 0 ] && [ "$tls" = 0 ]; then
  echo "client mode: pass"
else
  echo "client mode: FAIL (app exit $rc, TLS test exit $tls)" >&2
  exit 1
fi
