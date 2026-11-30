#!/usr/bin/env bash
# Downloads the pinned official Node.js runtime (darwin-arm64) from nodejs.org,
# verifies the tarball against the SHA-256 pinned below, and extracts only
# bin/node and LICENSE into a git-ignored cache. Prints the cache directory
# on the last line of stdout.
#
# To update: pick the new Node 24 LTS release, download
#   https://nodejs.org/dist/v<VERSION>/SHASUMS256.txt and SHASUMS256.txt.asc,
# verify the signature with the Node.js release keys
#   (https://github.com/nodejs/node#release-keys), then copy the line for
#   node-v<VERSION>-darwin-arm64.tar.gz into NODE_VERSION / NODE_SHA256 here.
set -euo pipefail

NODE_VERSION="24.22.3"
# From https://nodejs.org/dist/v24.22.3/SHASUMS256.txt
NODE_SHA256="ff6e17d4874b76d272212b908cc020d6e815fba5a6c7eaaa06add725840307fd"
NODE_ARCHIVE="node-v${NODE_VERSION}-darwin-arm64.tar.gz"
NODE_URL="https://nodejs.org/dist/v${NODE_VERSION}/${NODE_ARCHIVE}"

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE_ROOT="${SHM_NODE_CACHE:-$HERE/../.cache/node}"
mkdir -p "$CACHE_ROOT"
CACHE_ROOT="$(cd "$CACHE_ROOT" && pwd)"
OUT="$CACHE_ROOT/v${NODE_VERSION}-darwin-arm64"

if [[ -x "$OUT/node" && -f "$OUT/LICENSE" && "$(cat "$OUT/.sha256" 2>/dev/null)" == "$NODE_SHA256" ]]; then
  echo "node ${NODE_VERSION}: using verified cache" >&2
  echo "$OUT"
  exit 0
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
echo "node ${NODE_VERSION}: downloading ${NODE_ARCHIVE}" >&2
curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 --retry 2 \
  --output "$WORK/$NODE_ARCHIVE" "$NODE_URL"

ACTUAL="$(shasum -a 256 "$WORK/$NODE_ARCHIVE" | awk '{print $1}')"
if [[ "$ACTUAL" != "$NODE_SHA256" ]]; then
  echo "error: SHA-256 mismatch for $NODE_ARCHIVE" >&2
  echo "  expected $NODE_SHA256" >&2
  echo "  actual   $ACTUAL" >&2
  exit 1
fi
echo "node ${NODE_VERSION}: SHA-256 verified" >&2

# Extract only the two members we ship, into an empty directory.
mkdir "$WORK/extract"
PREFIX="node-v${NODE_VERSION}-darwin-arm64"
tar -xzf "$WORK/$NODE_ARCHIVE" -C "$WORK/extract" "$PREFIX/bin/node" "$PREFIX/LICENSE"
NODE_BIN="$WORK/extract/$PREFIX/bin/node"
[[ -f "$NODE_BIN" && ! -L "$NODE_BIN" ]] || { echo "error: bin/node missing or a symlink" >&2; exit 1; }
file -b "$NODE_BIN" | grep -q "Mach-O 64-bit executable arm64" || { echo "error: bin/node is not an arm64 Mach-O executable" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
install -m 0755 "$NODE_BIN" "$OUT/node"
install -m 0644 "$WORK/extract/$PREFIX/LICENSE" "$OUT/LICENSE"
echo "$NODE_SHA256" > "$OUT/.sha256"
echo "node ${NODE_VERSION}: cached" >&2
echo "$OUT"
