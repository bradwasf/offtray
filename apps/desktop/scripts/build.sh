#!/usr/bin/env bash
# Builds Offtray.app and a DMG for Apple Silicon.
#
#   apps/desktop/scripts/build.sh [--server PATH | --stub] [--out DIR] [--no-smoke]
#
#   (default)      builds the real server with the web UI embedded:
#                    corepack pnpm --filter @offtray/web build
#                    CARGO_TARGET_DIR=<repo>/target/desktop-server \
#                      cargo build --release -p offtray-server
#                  and bundles <repo>/target/desktop-server/release/offtray-server.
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
#     notarized and stapled when notarization credentials are present, in the
#     standard Tauri variables: APPLE_ID + APPLE_PASSWORD + APPLE_TEAM_ID, or
#     APPLE_API_KEY + APPLE_API_ISSUER + APPLE_API_KEY_PATH. Credentials are
#     passed to notarytool through the environment of this script only and
#     are never printed.
#
# Signing is done here, inside out, rather than by `tauri build`, because
# Tauri signs sidecars with the app's entitlements; the bundled server must
# carry exactly `app-sandbox` + `inherit` (see README, "App Sandbox").
set -euo pipefail
set +x

here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
tauri_dir="$here/src-tauri"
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
    echo "==> web UI and offtray-server (release, UI embedded)"
    (cd "$root" && corepack pnpm --filter @offtray/web build)
    (cd "$root" && CARGO_TARGET_DIR="$root/target/desktop-server" cargo build --release -p offtray-server)
    server="$root/target/desktop-server/release/offtray-server"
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
  OFFTRAY_BUILD_KIND="$kind" corepack pnpm exec tauri build \
    --target "$triple" --bundles app --no-sign --config "$gen/identity.json"
)
built="$tauri_dir/target/$triple/release/bundle/macos/$name.app"
[ -d "$built" ] || { echo "build: $built missing" >&2; exit 70; }

# 3. Stage, stamp, sign inside out.
mkdir -p "$out"
stage="$out/$artifact"
rm -rf "$stage"
mkdir -p "$stage"
ditto "$built" "$stage/$name.app"
app="$stage/$name.app"
/usr/libexec/PlistBuddy -c "Set :OfftrayBuildKind $kind" "$app/Contents/Info.plist" 2>/dev/null \
  || /usr/libexec/PlistBuddy -c "Add :OfftrayBuildKind string $kind" "$app/Contents/Info.plist"
xattr -cr "$app"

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

# 4. Notarize and staple (Developer ID + credentials only).
notarize() {
  local target="$1"
  if [ -n "${APPLE_API_KEY:-}" ] && [ -n "${APPLE_API_ISSUER:-}" ] && [ -n "${APPLE_API_KEY_PATH:-}" ]; then
    xcrun notarytool submit "$target" --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" \
      --issuer "$APPLE_API_ISSUER" --wait
  elif [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_PASSWORD:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ]; then
    xcrun notarytool submit "$target" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" \
      --team-id "$APPLE_TEAM_ID" --wait
  else
    return 1
  fi
}
notarized=0
if [ -n "$identity" ]; then
  zip="$gen/$artifact.zip"
  ditto -c -k --keepParent "$app" "$zip"
  if notarize "$zip"; then
    xcrun stapler staple "$app"
    spctl --assess --type execute --verbose=2 "$app"
    notarized=1
  else
    echo "==> no notarization credentials: signed but NOT notarized"
  fi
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
  if [ "$notarized" = 1 ] && notarize "$dmg"; then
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
