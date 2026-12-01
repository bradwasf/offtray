#!/usr/bin/env bash
# Builds the web UI and a release offtray-server that carries no build-machine
# paths, then verifies that.
#
#   scripts/build-release.sh [--target-dir DIR] [--skip-web] [--debug --no-verify]
#
#   --target-dir DIR  Cargo target directory (default: target/release-dist
#                     under the repository; CARGO_TARGET_DIR is ignored so a
#                     shared target directory cannot leak older objects).
#   --skip-web        reuse apps/web/dist as it is.
#   --debug           build the dev profile instead (used by `make demo`).
#                     Debug builds keep debug info, whose object-file paths
#                     the remapping does not cover, so pass --no-verify too.
#   --no-verify       skip the path check (only for builds that are not shipped).
#
# Why: Rust panic locations, `file!()` and C `__FILE__` strings embed absolute
# paths, which reveal the builder's home directory and user name. Cargo's
# `trim-paths` is not stable on the pinned toolchain, so this script remaps
# the paths itself:
#   Rust: RUSTFLAGS gains --remap-path-prefix for the repository, CARGO_HOME,
#         the rustup toolchain and HOME (most specific first). Flags the
#         caller already set in RUSTFLAGS are kept.
#   C/C++ (SQLCipher, AWS-LC, ...): CFLAGS / CXXFLAGS gain -ffile-prefix-map
#         for the same prefixes; the `cc` and `cmake` crates read them.
#
# After the build it runs `strings` over the binary and FAILS (exit 1) if the
# home directory, the user name or the repository's absolute path occurs.
# Prints the path of the binary as the last line of stdout.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
root_physical="$(cd "$root" && pwd -P)"
target_dir="$root/target/release-dist"
skip_web=0
verify=1
profile=release
while [ $# -gt 0 ]; do
  case "$1" in
    --target-dir) target_dir="${2:?--target-dir needs a path}"; shift ;;
    --skip-web) skip_web=1 ;;
    --debug) profile=debug ;;
    --no-verify) verify=0 ;;
    -h | --help) sed -n '2,28p' "$0"; exit 0 ;;
    *) echo "build-release: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done
case "$target_dir" in /*) ;; *) target_dir="$PWD/$target_dir" ;; esac

cd "$root"
home_logical="${HOME:?HOME is not set}"
home_physical="$(cd "$home_logical" && pwd -P)"
cargo_home="${CARGO_HOME:-$home_logical/.cargo}"
sysroot="$(rustc --print sysroot)"
rustup_home="${RUSTUP_HOME:-$home_logical/.rustup}"
user_name="$(id -un)"

# Prefix maps, most specific first (emitted in reverse below). Duplicates are
# harmless.
prefixes=(
  "$root=/offtray"
  "$root_physical=/offtray"
  "$sysroot=/rust-toolchain"
  "$rustup_home=/rustup"
  "$cargo_home=/cargo"
  "$home_logical=/home/builder"
  "$home_physical=/home/builder"
)

# Rust flags travel in CARGO_ENCODED_RUSTFLAGS (unit-separator delimited), so
# paths with spaces survive. Flags the caller already set are kept, whether
# they came in CARGO_ENCODED_RUSTFLAGS or RUSTFLAGS.
sep=$'\x1f'
rustflags="${CARGO_ENCODED_RUSTFLAGS:-}"
if [ -z "$rustflags" ] && [ -n "${RUSTFLAGS:-}" ]; then
  # shellcheck disable=SC2086 # RUSTFLAGS is whitespace separated by definition
  rustflags="$(IFS=' '; set -f; set -- $RUSTFLAGS; IFS="$sep"; echo "$*")"
fi
cflags="${CFLAGS:-}"
# Both rustc and the C compilers let the LAST matching map win, so emit the
# most generic prefix first. C flags are quoted for the `cc` crate.
for ((i = ${#prefixes[@]} - 1; i >= 0; i--)); do
  rustflags+="${rustflags:+$sep}--remap-path-prefix=${prefixes[i]}"
  cflags+=" \"-ffile-prefix-map=${prefixes[i]}\""
done

if [ "$skip_web" = 0 ]; then
  echo "==> web UI" >&2
  corepack pnpm --filter @offtray/web build >&2
fi

flag=(--release)
[ "$profile" = release ] || flag=()
echo "==> offtray-server ($profile, path-remapped, target dir $target_dir)" >&2
env -u RUSTFLAGS CC_SHELL_ESCAPED_FLAGS=1 CARGO_ENCODED_RUSTFLAGS="$rustflags" CFLAGS="${cflags# }" CXXFLAGS="${CXXFLAGS:-} ${cflags# }" \
  CARGO_TARGET_DIR="$target_dir" cargo build ${flag[@]+"${flag[@]}"} --locked -p offtray-server >&2
bin="$target_dir/$profile/offtray-server"
[ -x "$bin" ] || { echo "build-release: $bin missing" >&2; exit 70; }

# ---------------------------------------------------------------- verify
if [ "$verify" = 0 ]; then
  echo "build-release: path check skipped (--no-verify)" >&2
  echo "$bin"
  exit 0
fi
echo "==> verifying that $bin carries no build-machine paths" >&2
strings_out="$(mktemp)"
trap 'rm -f "$strings_out"' EXIT
strings -a "$bin" > "$strings_out"
bad=0
check() { # label needle
  local n
  n="$(grep -cF -- "$2" "$strings_out" || true)"
  printf '    %-26s %s\n' "$1" "$n" >&2
  [ "$n" = 0 ] || bad=1
}
check "home directory" "$home_logical"
[ "$home_physical" = "$home_logical" ] || check "home directory (physical)" "$home_physical"
check "repository path" "$root"
[ "$root_physical" = "$root" ] || check "repository path (physical)" "$root_physical"
# A very short user name would match unrelated strings; check it only when it
# is distinctive.
if [ "${#user_name}" -ge 5 ]; then check "user name \"$user_name\"" "$user_name"; fi
if [ "$bad" != 0 ]; then
  echo "build-release: FAILED: the binary still embeds build-machine paths. Examples:" >&2
  grep -F -e "$home_logical" -e "$home_physical" -e "$root" "$strings_out" | sort -u | head -5 | sed 's/^/      /' >&2
  exit 1
fi
echo "build-release: clean" >&2
echo "$bin"
