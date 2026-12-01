#!/usr/bin/env bash
# The smoke test of a *debug* app binary (not bundled, not sandboxed), with
# the server chosen through OFFTRAY_DEV_SERVER (debug builds only):
#
#   apps/desktop/scripts/smoke-debug.sh --profile stub            # the protocol stub's test page
#   apps/desktop/scripts/smoke-debug.sh --profile real --server PATH/offtray-server
#
# The stub profile is the policy matrix that needs a cooperating test page
# (frames, guessed IPC keys, 17 invalid payloads, foreign origins, two
# downloads); the real profile is what build.sh runs on the built app.
# Writes the JSON result to --out FILE (default: test-results/smoke-debug-<profile>.json, git-ignored).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
profile=stub
server=""
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --profile) profile="${2:?}"; shift ;;
    --server) server="${2:?}"; shift ;;
    --out) out="${2:?}"; shift ;;
    *) echo "smoke-debug: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done
if [ "$profile" = stub ] && [ -z "$server" ]; then
  (cd "$root" && CARGO_TARGET_DIR="$root/target/desktop-ipc" cargo build --quiet -p offtray-ipc --example stub-server)
  server="$root/target/desktop-ipc/debug/examples/stub-server"
fi
[ -x "$server" ] || { echo "smoke-debug: --server PATH is required for the $profile profile" >&2; exit 64; }
(cd "$here/src-tauri" && cargo build --quiet -p offtray-desktop)
[ -n "$out" ] || { mkdir -p "$here/test-results"; out="$here/test-results/smoke-debug-$profile.json"; }
set +e
OFFTRAY_DEV_SERVER="$server" "$here/src-tauri/target/debug/offtray-desktop" --smoke-test --smoke-profile "$profile" >"$out" 2>/dev/null
rc=$?
set -e
node -e '
  const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
  console.log(`smoke (${r.profile}, debug binary): ${r.result} (${r.passed} passed, ${r.failed} failed, ${r.durationMs} ms)`);
  for (const c of r.checks || []) if (!c.ok) console.log(`  FAIL ${c.name}: ${c.detail || ""}`);
' "$out"
echo "result: $out"
exit "$rc"
