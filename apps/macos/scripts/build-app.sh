#!/usr/bin/env bash
# Builds, assembles and signs the macOS app.
#
#   build-app.sh [--server-dir DIR] [--web-dir DIR] [--out DIR]
#
# --server-dir  Server bundle: server.mjs plus native addon files (*.node,
#               *.dylib) and any license files. Default: the stub server
#               (apps/macos/dev/stub-server.mjs), so the script works today.
# --web-dir     Built web UI (the `dist` directory of apps/web).
#               Default: apps/macos/dev/placeholder-web.
# --out         Output root. Default: apps/macos/build.
# --dev-allow-adhoc-addons
#               Local development builds only: sign the Node helper with
#               NodeHelper.dev-addons.entitlements (adds
#               disable-library-validation) so ad hoc signed native addons
#               load. Without a Team ID, library validation rejects them.
#               Refused together with CODESIGN_IDENTITY.
#
# Signing:
#   No CODESIGN_IDENTITY  -> ad hoc signature, stamped as a LOCAL DEVELOPMENT
#                            BUILD (About panel, SHMBuildKind, "-dev" in the
#                            artifact name). Runs only on this Mac.
#   CODESIGN_IDENTITY     -> Developer ID signature with secure timestamp; also
#   + NOTARY_PROFILE         notarization (xcrun notarytool keychain profile),
#                            stapling and Gatekeeper assessment. Both are required.
# Credentials are never passed on the command line or printed: notarytool
# reads them from the named keychain profile.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS="$(cd "$HERE/.." && pwd)"
REPO="$(cd "$MACOS/../.." && pwd)"

SERVER_DIR=""
WEB_DIR=""
OUT_ROOT="$MACOS/build"
DEV_ADDONS=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --server-dir) SERVER_DIR="$2"; shift 2 ;;
    --web-dir) WEB_DIR="$2"; shift 2 ;;
    --out) OUT_ROOT="$2"; shift 2 ;;
    --dev-allow-adhoc-addons) DEV_ADDONS=1; shift ;;
    -h|--help) sed -n '2,30p' "$0"; exit 0 ;;
    *) echo "error: unknown argument $1" >&2; exit 64 ;;
  esac
done

IDENTITY="${CODESIGN_IDENTITY:-}"
NOTARY="${NOTARY_PROFILE:-}"
if [[ -n "$IDENTITY" && "$DEV_ADDONS" == 1 ]]; then
  echo "error: --dev-allow-adhoc-addons is for ad hoc local builds only; Developer ID builds keep library validation." >&2
  exit 1
fi
if [[ -n "$IDENTITY" && -z "$NOTARY" ]]; then
  echo "error: CODESIGN_IDENTITY is set but NOTARY_PROFILE is not; a Developer ID build must be notarized." >&2
  exit 1
fi

step() { printf '\n==> %s\n' "$*"; }
mkdir -p "$OUT_ROOT"
OUT_ROOT="$(cd "$OUT_ROOT" && pwd)"
STAGE="$OUT_ROOT/stage"
rm -rf "$STAGE"
mkdir -p "$STAGE"

step "Generating Xcode project from project.config.json"
"$HERE/generate-project.sh"

step "Fetching the pinned Node runtime"
NODE_DIR="$("$HERE/fetch-node.sh" | tail -n 1)"

step "Staging server and web resources"
if [[ -z "$SERVER_DIR" ]]; then
  SERVER_DIR="$STAGE/server"
  mkdir -p "$SERVER_DIR"
  cp "$MACOS/dev/stub-server.mjs" "$SERVER_DIR/server.mjs"
  echo "server: stub (apps/macos/dev/stub-server.mjs)"
else
  SERVER_DIR="$(cd "$SERVER_DIR" && pwd)"
  echo "server: $SERVER_DIR"
fi
[[ -f "$SERVER_DIR/server.mjs" ]] || { echo "error: $SERVER_DIR/server.mjs not found" >&2; exit 1; }
if [[ -z "$WEB_DIR" ]]; then
  WEB_DIR="$MACOS/dev/placeholder-web"
  echo "web: placeholder (apps/macos/dev/placeholder-web)"
else
  WEB_DIR="$(cd "$WEB_DIR" && pwd)"
  echo "web: $WEB_DIR"
fi
[[ -f "$WEB_DIR/index.html" ]] || { echo "error: $WEB_DIR/index.html not found" >&2; exit 1; }

step "Building Release (arm64)"
DERIVED="$OUT_ROOT/DerivedData"
LOG="$OUT_ROOT/xcodebuild.log"
if ! xcodebuild -project "$MACOS/MacShell.xcodeproj" -scheme MacShell -configuration Release -arch arm64 \
  -derivedDataPath "$DERIVED" CODE_SIGNING_ALLOWED=NO build >"$LOG" 2>&1; then
  grep -E "error:|BUILD FAILED" "$LOG" | head -40 >&2 || tail -40 "$LOG" >&2
  echo "error: xcodebuild failed (full log: $LOG)" >&2
  exit 1
fi
WARNINGS="$(grep -cE "warning:" "$LOG" || true)"
echo "xcodebuild: BUILD SUCCEEDED ($WARNINGS warning lines; log: $LOG)"

BUILT_APP="$(find "$DERIVED/Build/Products/Release" -maxdepth 1 -name '*.app' -type d | head -n 1)"
[[ -d "$BUILT_APP" ]] || { echo "error: built app not found" >&2; exit 1; }
PLIST_BUDDY=/usr/libexec/PlistBuddy
NAME="$($PLIST_BUDDY -c 'Print :CFBundleName' "$BUILT_APP/Contents/Info.plist")"
VERSION="$($PLIST_BUDDY -c 'Print :CFBundleShortVersionString' "$BUILT_APP/Contents/Info.plist")"
BUNDLE_ID="$($PLIST_BUDDY -c 'Print :CFBundleIdentifier' "$BUILT_APP/Contents/Info.plist")"

if [[ -n "$IDENTITY" ]]; then
  BUILD_KIND="developer-id"; SUFFIX=""
else
  BUILD_KIND="local-development"; SUFFIX="-dev"
fi
ARTIFACT="$NAME-$VERSION-arm64$SUFFIX"
DEST="$OUT_ROOT/artifacts/$ARTIFACT"
APP="$DEST/$NAME.app"

step "Assembling $ARTIFACT/$NAME.app"
rm -rf "$DEST"
mkdir -p "$DEST"
ditto --norsrc --noextattr "$BUILT_APP" "$APP"
C="$APP/Contents"
mkdir -p "$C/Helpers" "$C/Resources/server" "$C/Resources/web" "$C/Resources/licenses"
install -m 0755 "$NODE_DIR/node" "$C/Helpers/node"
ditto --norsrc --noextattr "$SERVER_DIR" "$C/Resources/server"
ditto --norsrc --noextattr "$WEB_DIR" "$C/Resources/web"
install -m 0644 "$REPO/LICENSE" "$C/Resources/licenses/LICENSE.txt"
install -m 0644 "$REPO/NOTICE" "$C/Resources/licenses/NOTICE.txt"
install -m 0644 "$NODE_DIR/LICENSE" "$C/Resources/licenses/node-LICENSE.txt"
[[ -f "$REPO/THIRD_PARTY_NOTICES.md" ]] && install -m 0644 "$REPO/THIRD_PARTY_NOTICES.md" "$C/Resources/licenses/THIRD_PARTY_NOTICES.md"
$PLIST_BUDDY -c "Set :SHMBuildKind $BUILD_KIND" "$C/Info.plist"
echo "build kind: $BUILD_KIND"

step "Signing inside-out (hardened runtime)"
SIGN_ID="${IDENTITY:--}"
SIGN=(codesign --force --options runtime --sign "$SIGN_ID")
if [[ -n "$IDENTITY" ]]; then SIGN+=(--timestamp); else SIGN+=(--timestamp=none); fi

# 1. Nested Mach-O files in the server bundle (native addons), no entitlements.
NESTED=0
while IFS= read -r -d '' f; do
  if file -b "$f" | grep -q "Mach-O"; then
    "${SIGN[@]}" "$f" >/dev/null
    NESTED=$((NESTED + 1))
  fi
done < <(find "$C/Resources" "$C/Frameworks" -type f -print0 2>/dev/null)
echo "nested Mach-O files signed: $NESTED"
# 2. The Node helper, with its own minimal entitlements.
HELPER_ENTITLEMENTS="$MACOS/App/Entitlements/NodeHelper.entitlements"
if [[ -z "$IDENTITY" && "$NESTED" -gt 0 ]]; then
  if [[ "$DEV_ADDONS" == 1 ]]; then
    HELPER_ENTITLEMENTS="$MACOS/App/Entitlements/NodeHelper.dev-addons.entitlements"
    echo "WARNING: local development build: Node helper signed WITHOUT library validation (--dev-allow-adhoc-addons)."
  else
    echo "error: the server bundle contains $NESTED native Mach-O file(s). Ad hoc signatures have no Team ID," >&2
    echo "  so library validation would refuse them at runtime. Sign with a Developer ID (CODESIGN_IDENTITY +" >&2
    echo "  NOTARY_PROFILE), or for a local development build pass --dev-allow-adhoc-addons." >&2
    exit 1
  fi
fi
"${SIGN[@]}" --identifier "$BUNDLE_ID.node" --entitlements "$HELPER_ENTITLEMENTS" "$C/Helpers/node"
echo "signed Helpers/node ($(basename "$HELPER_ENTITLEMENTS"))"
# 3. The app itself.
"${SIGN[@]}" --entitlements "$MACOS/App/Entitlements/MacShell.entitlements" "$APP"
echo "signed $NAME.app"

step "Verifying signatures"
codesign --verify --deep --strict --verbose=2 "$APP"
codesign -d --entitlements - --xml "$APP" 2>/dev/null | plutil -convert xml1 -o - - | grep -E "<key>" | sed 's/^/  app entitlement: /'
codesign -d --entitlements - --xml "$C/Helpers/node" 2>/dev/null | plutil -convert xml1 -o - - | grep -E "<key>" | sed 's/^/  node entitlement: /'
codesign -dv "$APP" 2>&1 | grep -E "^(Identifier|Format|CodeDirectory|Signature|TeamIdentifier|Runtime)" | sed 's/^/  /'

if [[ -n "$IDENTITY" ]]; then
  step "Notarizing (keychain profile from NOTARY_PROFILE)"
  ZIP="$DEST/$ARTIFACT.zip"
  ditto -c -k --keepParent "$APP" "$ZIP"
  xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY" --wait
  rm -f "$ZIP"
  xcrun stapler staple "$APP"
  xcrun stapler validate "$APP"
  spctl --assess --type execute --verbose=4 "$APP"
  codesign --verify --deep --strict --verbose=2 "$APP"
else
  echo
  echo "LOCAL DEVELOPMENT BUILD: ad hoc signed, not notarized. It runs on this Mac only."
  echo "Gatekeeper will (correctly) refuse it elsewhere; do not distribute it."
fi

step "Done"
du -sh "$APP" | awk '{print "size: " $1}'
echo "app: $APP"
