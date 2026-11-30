#!/usr/bin/env bash
# Serializes pnpm commands that mutate node_modules or the lockfile, so that
# several contributors or agents sharing one checkout cannot corrupt them.
# Usage: scripts/pnpm-locked.sh add --filter @offtray/server some-package
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
lock="$root/.install.lock"
waited=0
until mkdir "$lock" 2>/dev/null; do
  sleep 2
  waited=$((waited + 2))
  if [ "$waited" -ge 600 ]; then
    echo "pnpm-locked: timed out waiting for $lock" >&2
    exit 1
  fi
done
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
cd "$root"
corepack pnpm "$@"
