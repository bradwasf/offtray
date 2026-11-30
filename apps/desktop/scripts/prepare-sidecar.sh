#!/usr/bin/env bash
# Puts the server binary that Tauri bundles as its sidecar (externalBin) at
# src-tauri/binaries/offtray-server-<target-triple>.
#
#   scripts/prepare-sidecar.sh                      # build and use the stub (debug)
#   scripts/prepare-sidecar.sh --release            # build and use the stub (release)
#   scripts/prepare-sidecar.sh --server PATH        # use a real offtray-server binary
#
# The stub is `crates/offtray-ipc/examples/stub-server.rs`. Switching to the
# real server is this one path argument (build.sh passes it through).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
triple="${OFFTRAY_TARGET_TRIPLE:-aarch64-apple-darwin}"
profile=debug
server=""
while [ $# -gt 0 ]; do
  case "$1" in
    --release) profile=release ;;
    --server) server="${2:?--server needs a path}"; shift ;;
    *) echo "prepare-sidecar: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done

if [ -z "$server" ]; then
  export CARGO_TARGET_DIR="$root/target/ipc"
  flags=(--example stub-server)
  [ "$profile" = release ] && flags+=(--release)
  if ! (cd "$root" && cargo build --quiet -p offtray-ipc "${flags[@]}" 2>/dev/null); then
    # The root workspace may not load while another crate is mid-edit. Build
    # offtray-ipc alone in a temporary workspace with the same
    # [workspace.package] and [workspace.lints].
    echo "prepare-sidecar: root workspace did not build; building offtray-ipc in isolation" >&2
    iso="$(mktemp -d)"
    trap 'rm -rf "$iso"' EXIT
    mkdir -p "$iso/crates"
    sed -E 's#^members = .*#members = ["crates/offtray-ipc"]#' "$root/Cargo.toml" > "$iso/Cargo.toml"
    cp "$root/rust-toolchain.toml" "$iso/"
    ln -s "$root/crates/offtray-ipc" "$iso/crates/offtray-ipc"
    (cd "$iso" && cargo build --quiet --manifest-path crates/offtray-ipc/Cargo.toml "${flags[@]}")
  fi
  server="$CARGO_TARGET_DIR/$profile/examples/stub-server"
fi
if [ ! -x "$server" ]; then
  echo "prepare-sidecar: $server is not an executable" >&2
  exit 66
fi
if ! file "$server" | grep -q 'arm64'; then
  echo "prepare-sidecar: $server is not an arm64 Mach-O binary" >&2
  exit 65
fi
mkdir -p "$here/src-tauri/binaries"
install -m 0755 "$server" "$here/src-tauri/binaries/offtray-server-$triple"
echo "sidecar: $(basename "$server") -> src-tauri/binaries/offtray-server-$triple"
