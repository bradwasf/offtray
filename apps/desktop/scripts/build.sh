#!/usr/bin/env bash
# Builds Offtray.app and a DMG for Apple Silicon.
#
#   apps/desktop/scripts/build.sh [--server PATH | --stub] [--out DIR] [--no-smoke]
#
#   (default)      builds the web UI and the real server through the
#                  repository's scripts/build-release.sh (path-remapped and
#                  verified) and bundles target/release-dist/release/offtray-server.
#   --server PATH  bundle this prebuilt real `offtray-server` (arm64 Mach-O).
#   --stub         bundle the protocol stub (crates/offtray-ipc example)
#                  instead; the smoke test then runs its `stub` profile.
#   --out DIR      artifact directory (default: apps/desktop/artifacts).
#   --no-smoke     skip the built-app smoke test.
#
# Signing:
#   - Without APPLE_SIGNING_IDENTITY everything is signed ad hoc and the build
#     is stamped "local-development": the About panel says so and artifact
#     names end in -dev. Such a build runs only on the Mac that built it. Do
#     not distribute it.
#   - With APPLE_SIGNING_IDENTITY="Developer ID Application: ... (TEAMID)"
#     the app is signed with the hardened runtime and a secure timestamp, and
#     notarized and stapled when ONE of these notarization methods is set:
#       - an App Store Connect API key: APPLE_API_KEY (key ID), APPLE_API_ISSUER
#         (issuer ID) and APPLE_API_KEY_PATH (the AuthKey_<id>.p8 file, which
#         must be readable by its owner only);
#       - a notarytool Keychain profile: APPLE_NOTARY_PROFILE=NAME, created
#         once with `xcrun notarytool store-credentials NAME`, which prompts
#         for the secret and keeps it in the Keychain.
#     Neither puts a secret on a command line. Apple ID + app-specific
#     password notarization (APPLE_ID / APPLE_PASSWORD) is refused: notarytool
#     would receive the password as an argument, readable by other processes
#     (security review 2026-12, "Still open"). A half-set or ambiguous
#     configuration fails before anything is built, and a notarization that
#     was configured but fails stops the build. No secret is printed.
#
# Build paths (security review F-09): the app is built with the same path
# remapping as scripts/build-release.sh (rustc --remap-path-prefix and C
# -ffile-prefix-map for the repository, CARGO_HOME, the rustup toolchain and
# HOME; flags the caller set are kept), and before signing every file of the
# bundle, plus the setup UI and web UI assets that are embedded compressed, is
# checked: the build FAILS if the home directory, the user name or the
# repository's absolute path occurs.
#
# Signing is done here, inside out, rather than by `tauri build`, because
# Tauri signs sidecars with the app's entitlements; the bundled server must
# carry exactly `app-sandbox` + `inherit` (see README, "App Sandbox").
set -euo pipefail
set +x

# Notarization settings stay in this shell: they are taken out of the
# environment so that nothing this script starts (pnpm, cargo build scripts,
# tauri, the smoke test) inherits them (security review N-2). notarize()
# reads these shell copies. Of APPLE_ID / APPLE_PASSWORD only whether they
# are set is kept. The certificate itself never reaches this script; it is in
# the keychain.
notary_api_key="${APPLE_API_KEY:-}"
notary_api_issuer="${APPLE_API_ISSUER:-}"
notary_api_key_path="${APPLE_API_KEY_PATH:-}"
notary_profile="${APPLE_NOTARY_PROFILE:-}"
refused_apple_id="${APPLE_ID:+set}${APPLE_PASSWORD:+set}"
unset APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH APPLE_NOTARY_PROFILE \
  APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD

notary_fail() {
  echo "build: $1" >&2
  cat >&2 <<'NOTARY'
Supported notarization methods (neither puts a secret on a command line):
  - an App Store Connect API key: APPLE_API_KEY (key ID), APPLE_API_ISSUER
    (issuer ID) and APPLE_API_KEY_PATH (path to AuthKey_<id>.p8, chmod 600);
  - a notarytool Keychain profile: run `xcrun notarytool store-credentials NAME`
    once (it prompts for the secret and stores it in the Keychain), then set
    APPLE_NOTARY_PROFILE=NAME.
See apps/desktop/README.md, "Packaging and signing".
NOTARY
  exit 2
}
if [ -n "$refused_apple_id" ]; then
  notary_fail "APPLE_ID / APPLE_PASSWORD notarization is not supported: notarytool would get the app-specific password as a command-line argument, which other processes can read. Unset both."
fi
api_parts=0
for part in "$notary_api_key" "$notary_api_issuer" "$notary_api_key_path"; do
  if [ -n "$part" ]; then api_parts=$((api_parts + 1)); fi
done
notary_method=""
case "$api_parts" in
  0) ;;
  3) notary_method=api-key ;;
  *) notary_fail "APPLE_API_KEY, APPLE_API_ISSUER and APPLE_API_KEY_PATH must be set together ($api_parts of 3 are set)." ;;
esac
if [ -n "$notary_profile" ]; then
  [ -z "$notary_method" ] || notary_fail "set either the App Store Connect API key or APPLE_NOTARY_PROFILE, not both."
  notary_method=profile
fi
if [ "$notary_method" = api-key ]; then
  { [ -f "$notary_api_key_path" ] && [ -r "$notary_api_key_path" ]; } ||
    notary_fail "APPLE_API_KEY_PATH is not a readable file."
  # The key is a secret: group and others must have no access to it.
  case "$(stat -f '%Lp' "$notary_api_key_path")" in
    *00) ;;
    *) notary_fail "APPLE_API_KEY_PATH is accessible to other users; run chmod 600 on it." ;;
  esac
  notary_api_key_path="$(cd "$(dirname "$notary_api_key_path")" && pwd -P)/$(basename "$notary_api_key_path")"
fi
unset api_parts part refused_apple_id

here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
tauri_dir="$here/src-tauri"

# ------------------------------------------------- build-path remapping
root_physical="$(cd "$root" && pwd -P)"
home_logical="${HOME:?HOME is not set}"
home_physical="$(cd "$home_logical" && pwd -P)"
cargo_home="${CARGO_HOME:-$home_logical/.cargo}"
rustup_home="${RUSTUP_HOME:-$home_logical/.rustup}"
sysroot="$(cd "$tauri_dir" && rustc --print sysroot)"
user_name="$(id -un)"
# Most specific first; emitted in reverse because the LAST matching map wins.
prefixes=(
  "$root=/offtray"
  "$root_physical=/offtray"
  "$sysroot=/rust-toolchain"
  "$rustup_home=/rustup"
  "$cargo_home=/cargo"
  "$home_logical=/home/builder"
  "$home_physical=/home/builder"
)
sep=$'\x1f'
remap_rustflags="${CARGO_ENCODED_RUSTFLAGS:-}"
if [ -z "$remap_rustflags" ] && [ -n "${RUSTFLAGS:-}" ]; then
  # shellcheck disable=SC2086 # RUSTFLAGS is whitespace separated by definition
  remap_rustflags="$(IFS=' '; set -f; set -- $RUSTFLAGS; IFS="$sep"; echo "$*")"
fi
remap_cflags="${CFLAGS:-}"
for ((i = ${#prefixes[@]} - 1; i >= 0; i--)); do
  remap_rustflags+="${remap_rustflags:+$sep}--remap-path-prefix=${prefixes[i]}"
  remap_cflags+=" \"-ffile-prefix-map=${prefixes[i]}\""
done
remapped() { # command...: runs it with the remapping flags
  env -u RUSTFLAGS CC_SHELL_ESCAPED_FLAGS=1 CARGO_ENCODED_RUSTFLAGS="$remap_rustflags" \
    CFLAGS="${remap_cflags# }" CXXFLAGS="${CXXFLAGS:-} ${remap_cflags# }" "$@"
}
# Occurrences of build-machine paths in the given files/directories (all
# bytes, recursively); prints one line per needle with a count, returns 1 if
# any count is non-zero.
needles=("$home_logical" "$root")
[ "$home_physical" = "$home_logical" ] || needles+=("$home_physical")
[ "$root_physical" = "$root" ] || needles+=("$root_physical")
[ "${#user_name}" -lt 5 ] || needles+=("$user_name")
path_hits() { # label path...
  local label="$1" total=0 n f
  shift
  local list
  list="$(mktemp)"
  find "$@" -type f -print0 2>/dev/null | while IFS= read -r -d '' f; do strings -a "$f"; done >"$list"
  for n in "${needles[@]}"; do
    total=$((total + $(grep -cF -- "$n" "$list" || true)))
  done
  rm -f "$list"
  echo "$total"
}
triple=aarch64-apple-darwin
server=""
stub=0
out="$here/artifacts"
smoke=1
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="${2:?--server needs a path}"; shift ;;
    --stub) stub=1 ;;
    --out) out="${2:?--out needs a directory}"; shift ;;
    --no-smoke) smoke=0 ;;
    *) echo "build: unknown argument $1" >&2; exit 64 ;;
  esac
  shift
done

[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || { echo "build: needs an Apple Silicon Mac" >&2; exit 69; }

json() { node -e 'const c=require(process.argv[1]); process.stdout.write(String(c[process.argv[2]]))' "$root/project.config.json" "$1"; }
name="$(json displayName)"
bundle_id="$(json bundleId)"
version="$(json version)"
min_macos="$(json minimumMacOS)"

identity="${APPLE_SIGNING_IDENTITY:-}"
if [ -n "$identity" ]; then
  kind=release
  suffix=""
else
  kind=local-development
  suffix="-dev"
fi
artifact="$name-$version-arm64$suffix"
echo "==> $artifact ($kind)"

# 1. Sidecar: the real server (default), or the stub.
if [ "$stub" = 1 ]; then
  [ -z "$server" ] || { echo "build: --stub and --server exclude each other" >&2; exit 64; }
  "$here/scripts/prepare-sidecar.sh" --release
  smoke_profile=stub
else
  if [ -z "$server" ]; then
    echo "==> web UI and offtray-server through scripts/build-release.sh (path-remapped, verified)"
    server="$("$root/scripts/build-release.sh" | tail -n 1)"
  fi
  "$here/scripts/prepare-sidecar.sh" --server "$server"
  smoke_profile=real
fi

# 2. The app (identity from project.config.json; Tauri does not sign).
gen="$(mktemp -d)"
trap 'rm -rf "$gen"' EXIT
node -e '
  const [name, id, version, min] = process.argv.slice(1);
  process.stdout.write(JSON.stringify({ productName: name, mainBinaryName: name, identifier: id, version,
    bundle: { macOS: { minimumSystemVersion: min } } }));
' "$name" "$bundle_id" "$version" "$min_macos" > "$gen/identity.json"
(
  cd "$here"
  OFFTRAY_BUILD_KIND="$kind" remapped corepack pnpm exec tauri build \
    --target "$triple" --bundles app --no-sign --config "$gen/identity.json"
)
built="$tauri_dir/target/$triple/release/bundle/macos/$name.app"
[ -d "$built" ] || { echo "build: $built missing" >&2; exit 70; }

# 3. Stage, stamp, sign inside out.
mkdir -p "$out"
stage="$out/$artifact"
before_hits=""
[ -d "$stage/$name.app" ] && before_hits="$(path_hits before "$stage/$name.app")"
rm -rf "$stage"
mkdir -p "$stage"
ditto "$built" "$stage/$name.app"
app="$stage/$name.app"
/usr/libexec/PlistBuddy -c "Set :OfftrayBuildKind $kind" "$app/Contents/Info.plist" 2>/dev/null \
  || /usr/libexec/PlistBuddy -c "Add :OfftrayBuildKind string $kind" "$app/Contents/Info.plist"
xattr -cr "$app"

# Build-machine paths: every file of the bundle (both Mach-O binaries, the
# plist, resources) and the UI assets the binaries embed compressed (the
# setup UI in the app, the web UI in the server).
echo "==> build-machine paths (home directory, user name, repository path)"
fail_paths=0
while IFS= read -r -d '' f; do
  n="$(path_hits "$f" "$f")"
  if file -b "$f" | grep -q 'Mach-O'; then
    printf '    %-60s %s\n' "${f#"$app"/}" "$n"
  fi
  [ "$n" = 0 ] || { echo "    FOUND in ${f#"$app"/}" >&2; fail_paths=1; }
done < <(find "$app" -type f -print0)
for assets in "$here/ui/dist" "$root/apps/web/dist"; do
  if [ -d "$assets" ]; then
    n="$(path_hits "$assets" "$assets")"
    printf '    %-60s %s\n' "${assets#"$root"/} (embedded assets)" "$n"
    [ "$n" = 0 ] || fail_paths=1
  fi
done
after_hits="$(path_hits after "$app")"
echo "    occurrences in the bundle: before ${before_hits:-n/a (no previous artifact)}, after $after_hits"
if [ "$fail_paths" != 0 ]; then
  echo "build: FAILED: build-machine paths in the bundle or its embedded assets" >&2
  exit 1
fi

sign_args=(--force --options runtime)
if [ -n "$identity" ]; then
  sign_args+=(--timestamp --sign "$identity")
else
  sign_args+=(--timestamp=none --sign -)
fi
codesign "${sign_args[@]}" --entitlements "$tauri_dir/entitlements/offtray-server.entitlements" \
  "$app/Contents/MacOS/offtray-server"
codesign "${sign_args[@]}" --entitlements "$tauri_dir/entitlements/Offtray.entitlements" "$app"
codesign --verify --deep --strict --verbose=2 "$app"
echo "==> entitlements (app)"
codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -convert xml1 -o - - | grep -E '<key>' || true
echo "==> entitlements (server)"
codesign -d --entitlements - --xml "$app/Contents/MacOS/offtray-server" 2>/dev/null | plutil -convert xml1 -o - - | grep -E '<key>' || true

# 4. Notarize and staple (Developer ID + a notarization method only). Only
#    the key file's path, the key and issuer IDs, or the Keychain profile's
#    name reach notarytool's command line; the secret stays in the key file
#    or the Keychain. notarize is never called as an `if` condition, so a
#    failure stops the build instead of passing for "not configured".
notarize() {
  local target="$1"
  case "$notary_method" in
    api-key)
      xcrun notarytool submit "$target" --key "$notary_api_key_path" --key-id "$notary_api_key" \
        --issuer "$notary_api_issuer" --wait
      ;;
    profile)
      xcrun notarytool submit "$target" --keychain-profile "$notary_profile" --wait
      ;;
    *)
      echo "build: notarize called without a notarization method" >&2
      return 1
      ;;
  esac
}
notarized=0
if [ -n "$identity" ]; then
  if [ -n "$notary_method" ]; then
    zip="$gen/$artifact.zip"
    ditto -c -k --keepParent "$app" "$zip"
    echo "==> notarizing ($notary_method)"
    notarize "$zip"
    xcrun stapler staple "$app"
    spctl --assess --type execute --verbose=2 "$app"
    notarized=1
  else
    echo "==> no notarization method set: signed but NOT notarized"
  fi
elif [ -n "$notary_method" ]; then
  echo "==> a notarization method is set but APPLE_SIGNING_IDENTITY is not: ad hoc build, NOT notarized"
fi

# 5. Smoke test of the built app (temporary data, test Keychain service,
#    demo data, no visible windows; it quits by itself).
if [ "$smoke" = 1 ]; then
  echo "==> smoke test ($smoke_profile profile)"
  result="$stage/smoke-test.json"
  exe="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")"
  set +e
  "$app/Contents/MacOS/$exe" --smoke-test --smoke-profile "$smoke_profile" > "$result" 2>"$gen/smoke.log"
  rc=$?
  set -e
  node -e '
    const r = require(process.argv[1]);
    console.log(`smoke test: ${r.result} (${r.passed} passed, ${r.failed} failed, ${r.durationMs} ms, sandboxed ${r.sandboxed}, development build ${r.developmentBuild})`);
    for (const c of r.checks || []) if (!c.ok) console.log(`  FAIL ${c.name}: ${c.detail || ""}`);
  ' "$result" || true
  # The sandbox probe must not have created anything outside the container.
  if ls -d /private/var/tmp/offtray-sandbox-probe-* >/dev/null 2>&1; then
    echo "build: the sandbox probe directory exists outside the container" >&2
    exit 1
  fi
  if [ "$rc" != 0 ]; then
    echo "smoke test: FAIL (exit $rc, see $result)" >&2
    exit 1
  fi
fi

# 6. DMG with an Applications link, then checksum.
dmg="$out/$artifact.dmg"
rm -f "$dmg" "$dmg.sha256"
dmgroot="$gen/dmg"
mkdir -p "$dmgroot"
ditto "$app" "$dmgroot/$name.app"
ln -s /Applications "$dmgroot/Applications"
hdiutil create -quiet -volname "$name $version" -srcfolder "$dmgroot" -fs HFS+ -format UDZO "$dmg"
if [ -n "$identity" ]; then
  codesign --force --timestamp --sign "$identity" "$dmg"
  if [ "$notarized" = 1 ]; then
    notarize "$dmg"
    xcrun stapler staple "$dmg"
  fi
fi
(cd "$out" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256" && shasum -a 256 -c "$(basename "$dmg").sha256")

echo "==> artifacts"
du -sh "$app" "$dmg" | sed "s#$out/##"
printf 'bytes: app %s, server %s, dmg %s\n' \
  "$(du -sk "$app" | awk '{print $1*1024}')" \
  "$(stat -f %z "$app/Contents/MacOS/offtray-server")" \
  "$(stat -f %z "$dmg")"
if [ "$kind" = local-development ]; then
  exe="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")"
  grep -q "local development build" "$app/Contents/MacOS/$exe" \
    && [ "$(/usr/libexec/PlistBuddy -c 'Print :OfftrayBuildKind' "$app/Contents/Info.plist")" = local-development ] \
    || { echo "build: the development build is not labelled as such" >&2; exit 1; }
  echo "About panel: \"$version (local development build)\"; OfftrayBuildKind local-development; artifact $artifact"
fi
echo "app:      $app"
echo "dmg:      $dmg"
echo "checksum: $dmg.sha256"
[ "$kind" = local-development ] && echo "NOTE: local development build (ad hoc signature, not notarized). Do not distribute."
exit 0
