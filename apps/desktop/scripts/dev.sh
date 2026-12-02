#!/usr/bin/env bash
# Runs the desktop app in development: `tauri dev` (debug build, not
# sandboxed, setup UI served by Vite with hot reload) around a local server.
#
#   apps/desktop/scripts/dev.sh                 # the real offtray-server (debug), web UI embedded
#   apps/desktop/scripts/dev.sh --skip-web      # same, reusing apps/web/dist as it is
#   apps/desktop/scripts/dev.sh --server PATH   # this prebuilt offtray-server (arm64 Mach-O)
#   apps/desktop/scripts/dev.sh --stub          # the protocol stub and its test page
#
# Default: the web UI and a debug `offtray-server` are built through the
# repository's scripts/build-release.sh (`--debug --no-verify`, as `make demo`
# does) into ${CARGO_TARGET_DIR:-target}, so the app shows the real server and
# the real web UI. The server embeds the web UI when it is built: after a
# change under apps/web, stop the app and run this again. `--stub` is the
# shell-policy loop (bridge, navigation and request probes on the stub's own
# test page), what `dev` ran before.
#
# Debug builds keep their data in
# ~/Library/Application Support/app.offtray.Offtray.dev and their Keychain
# items under the service prefix app.offtray.Offtray.dev, so they never touch
# a release install. For synthetic mail, turn on demo data in the app's
# Settings; it needs no account and no network.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
mode=real
server=""
skip_web=()
while [ $# -gt 0 ]; do
  case "$1" in
    --stub) mode=stub ;;
    --server) server="${2:?--server needs a path}"; shift ;;
    --skip-web) skip_web=(--skip-web) ;;
    -h | --help) sed -n '2,22p' "$0"; exit 0 ;;
    *) echo "dev: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done
if [ "$mode" = stub ] && [ -n "$server" ]; then
  echo "dev: --stub and --server exclude each other" >&2
  exit 64
fi

if [ "$mode" = stub ]; then
  "$here/scripts/prepare-sidecar.sh"
  cd "$here"
  exec corepack pnpm exec tauri dev
fi

if [ -z "$server" ]; then
  target_dir="${CARGO_TARGET_DIR:-$root/target}"
  server="$("$root/scripts/build-release.sh" --debug --no-verify --target-dir "$target_dir" ${skip_web[@]+"${skip_web[@]}"} | tail -n 1)"
fi
case "$server" in /*) ;; *) server="$PWD/$server" ;; esac
# Tauri needs the sidecar file to build the app; OFFTRAY_DEV_SERVER (honoured
# by debug builds only, absolute paths only) then runs exactly this binary.
"$here/scripts/prepare-sidecar.sh" --server "$server"
export OFFTRAY_DEV_SERVER="$server"
echo "dev: server $server" >&2
cd "$here"
exec corepack pnpm exec tauri dev
