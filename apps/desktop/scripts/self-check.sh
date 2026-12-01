#!/usr/bin/env bash
# Normal-mode launch check (debug builds only):
#
#   apps/desktop/scripts/self-check.sh [--out DIR]
#
# Builds a debug app bundle (`tauri build --debug`, identity from
# project.config.json, no signing; the sidecar currently in
# src-tauri/binaries, normally the real server put there by build.sh) and
# runs `Offtray.app/Contents/MacOS/Offtray --self-check`: the normal launch
# paths with visible windows, temporary data and a test Keychain service,
# recording windows, menus and the menu-bar item, snapshotting each window
# with WebKit's own snapshot API, then quitting by itself. Windows appear on
# screen for about half a minute; nothing is installed or registered.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$here/test-results/self-check"
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out="${2:?}"; shift ;;
    *) echo "self-check: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done
json() { node -e 'const c=require(process.argv[1]); process.stdout.write(String(c[process.argv[2]]))' "$root/project.config.json" "$1"; }
name="$(json displayName)"
gen="$(mktemp -d)"
trap 'rm -rf "$gen"' EXIT
node -e '
  const [name, id, version, min] = process.argv.slice(1);
  process.stdout.write(JSON.stringify({ productName: name, mainBinaryName: name, identifier: id, version,
    bundle: { macOS: { minimumSystemVersion: min } } }));
' "$name" "$(json bundleId)" "$(json version)" "$(json minimumMacOS)" >"$gen/identity.json"
[ -e "$here/src-tauri/binaries/offtray-server-aarch64-apple-darwin" ] || { echo "self-check: no sidecar; run build.sh or prepare-sidecar.sh first" >&2; exit 66; }
(cd "$here" && corepack pnpm exec tauri build --debug --target aarch64-apple-darwin --bundles app --no-sign --config "$gen/identity.json" >"$gen/build.log" 2>&1) \
  || { tail -30 "$gen/build.log" >&2; exit 1; }
app="$here/src-tauri/target/aarch64-apple-darwin/debug/bundle/macos/$name.app"
rm -rf "$out"
mkdir -p "$out"
set +e
"$app/Contents/MacOS/$name" --self-check --self-check-output "$out/self-check.json" --self-check-screenshots "$out" >/dev/null 2>"$gen/run.log"
rc=$?
set -e
node -e '
  const r = require(process.argv[1]);
  console.log(`self-check: ${r.result}`);
  for (const c of r.checks || []) console.log(`  ${c.ok ? "ok  " : "FAIL"} ${c.name}${c.detail ? ": " + c.detail.slice(0, 160) : ""}`);
' "$out/self-check.json"
ls -la "$out"
exit "$rc"
