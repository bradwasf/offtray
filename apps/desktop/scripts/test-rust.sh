#!/usr/bin/env bash
# Rust checks for the desktop app and the protocol crate:
#   offtray-ipc: fmt, clippy, tests (incl. the tokio feature), stub build;
#   desktop workspace: fmt, clippy, tests (unit, meta/TLS, supervisor vs stub).
# The Tauri app crate needs the sidecar file in place (prepare-sidecar.sh).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
export CARGO_TARGET_DIR="$root/target/ipc"

ipc() {
  # Root workspace, or offtray-ipc alone when another member does not load.
  local sub="$1"
  shift
  if (cd "$root" && cargo metadata --no-deps --format-version 1 >/dev/null 2>&1); then
    (cd "$root" && cargo "$sub" -p offtray-ipc "$@")
  else
    echo "test-rust: root workspace does not load; checking offtray-ipc in isolation" >&2
    iso="$(mktemp -d)"
    mkdir -p "$iso/crates"
    sed -E 's#^members = .*#members = ["crates/offtray-ipc"]#' "$root/Cargo.toml" > "$iso/Cargo.toml"
    cp "$root/rust-toolchain.toml" "$iso/"
    ln -s "$root/crates/offtray-ipc" "$iso/crates/offtray-ipc"
    (cd "$iso" && cargo "$sub" --manifest-path crates/offtray-ipc/Cargo.toml "$@")
    rm -rf "$iso"
  fi
}

echo "==> offtray-ipc"
rustfmt --edition 2024 --check --config-path "$root/rustfmt.toml" \
  "$root"/crates/offtray-ipc/src/*.rs "$root"/crates/offtray-ipc/tests/*.rs "$root"/crates/offtray-ipc/examples/*.rs
ipc clippy --all-features --all-targets -- -D warnings
ipc test
ipc test --all-features
ipc build --example stub-server
export OFFTRAY_STUB_SERVER="$CARGO_TARGET_DIR/debug/examples/stub-server"

echo "==> desktop workspace"
[ -e "$here/src-tauri/binaries/offtray-server-aarch64-apple-darwin" ] || "$here/scripts/prepare-sidecar.sh" --server "$OFFTRAY_STUB_SERVER"
unset CARGO_TARGET_DIR
cd "$here/src-tauri"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
