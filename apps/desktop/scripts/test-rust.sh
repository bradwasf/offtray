#!/usr/bin/env bash
# Rust checks for the desktop app's own crates: offtray-desktop,
# offtray-desktop-core and offtray-desktop-macos (the src-tauri workspace).
#
#   1. rustfmt --check and clippy -D warnings on those three crates only
#      (`cargo fmt -p`, `cargo clippy --no-deps -p`): nothing else of the
#      repository is formatted or linted from here.
#   2. Their tests: unit tests, the meta/TLS checks, the supervisor against
#      the stub server, and (when OFFTRAY_REAL_SERVER names an
#      offtray-server binary) the meta check against the real server's HTTPS
#      listener.
#
# offtray-ipc is owned elsewhere. It is only *built* here, for its stub
# example (the supervisor tests' fake server), and its tests are run because
# the app relies on its codec; it is neither formatted nor linted. Each step
# uses its own target directory so it does not block other builds.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
ipc_target="$root/target/desktop-ipc"
crates=(-p offtray-desktop -p offtray-desktop-core -p offtray-desktop-macos)

ipc() {
  # From the root workspace when it loads (another member may be mid-edit),
  # else offtray-ipc alone in a temporary workspace with the same
  # [workspace.package] and [workspace.lints].
  local sub="$1"
  shift
  if (cd "$root" && cargo metadata --no-deps --format-version 1 >/dev/null 2>&1); then
    (cd "$root" && CARGO_TARGET_DIR="$ipc_target" cargo "$sub" --quiet -p offtray-ipc "$@")
  else
    echo "test-rust: root workspace does not load; using offtray-ipc in isolation" >&2
    local iso
    iso="$(mktemp -d)"
    mkdir -p "$iso/crates"
    sed -E 's#^members = .*#members = ["crates/offtray-ipc"]#' "$root/Cargo.toml" >"$iso/Cargo.toml"
    cp "$root/rust-toolchain.toml" "$iso/"
    ln -s "$root/crates/offtray-ipc" "$iso/crates/offtray-ipc"
    (cd "$iso" && CARGO_TARGET_DIR="$ipc_target" cargo "$sub" --quiet --manifest-path crates/offtray-ipc/Cargo.toml "$@")
    rm -rf "$iso"
  fi
}

echo "==> offtray-ipc (build the stub, run its tests; not linted here)"
ipc build --example stub-server
ipc test --all-features
export OFFTRAY_STUB_SERVER="$ipc_target/debug/examples/stub-server"

echo "==> desktop crates: rustfmt --check"
cd "$here/src-tauri"
[ -e binaries/offtray-server-aarch64-apple-darwin ] || "$here/scripts/prepare-sidecar.sh" --server "$OFFTRAY_STUB_SERVER"
cargo fmt "${crates[@]}" -- --check

echo "==> desktop crates: clippy -D warnings"
cargo clippy --no-deps "${crates[@]}" --all-targets -- -D warnings

echo "==> desktop crates: tests"
cargo test "${crates[@]}"
