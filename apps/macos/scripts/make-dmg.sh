#!/usr/bin/env bash
# Packages a built app into a standard DMG (app + Applications symlink) with
# a .sha256 file beside it.
#
#   make-dmg.sh <path/to/Name.app> [output-dir]
#
# The file name is <Name>-<version>-arm64[-dev].dmg; "-dev" marks every build
# that is not Developer ID signed and notarized. With CODESIGN_IDENTITY and
# NOTARY_PROFILE set, the DMG is signed, notarized and stapled as well.
set -euo pipefail

APP="${1:?usage: make-dmg.sh <path/to/Name.app> [output-dir]}"
APP="$(cd "$(dirname "$APP")" && pwd)/$(basename "$APP")"
OUT="${2:-$(dirname "$(dirname "$APP")")}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"

PB=/usr/libexec/PlistBuddy
NAME="$($PB -c 'Print :CFBundleName' "$APP/Contents/Info.plist")"
VERSION="$($PB -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist")"
KIND="$($PB -c 'Print :SHMBuildKind' "$APP/Contents/Info.plist" 2>/dev/null || echo local-development)"
SUFFIX="-dev"
[[ "$KIND" == "developer-id" ]] && SUFFIX=""
ARCHS="$(lipo -archs "$APP/Contents/MacOS/$($PB -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")")"
[[ "$ARCHS" == "arm64" ]] || { echo "error: expected an arm64-only app, found: $ARCHS" >&2; exit 1; }

DMG="$OUT/$NAME-$VERSION-arm64$SUFFIX.dmg"
STAGING="$(mktemp -d)"
trap 'rm -rf "$STAGING"' EXIT
ditto "$APP" "$STAGING/$NAME.app"
ln -s /Applications "$STAGING/Applications"

rm -f "$DMG" "$DMG.sha256"
hdiutil create -quiet -volname "$NAME $VERSION" -srcfolder "$STAGING" -fs HFS+ -format UDZO -ov "$DMG"

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
  codesign --force --sign "$CODESIGN_IDENTITY" --timestamp "$DMG"
  if [[ -n "${NOTARY_PROFILE:-}" ]]; then
    xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$DMG"
    spctl --assess --type open --context context:primary-signature --verbose=4 "$DMG"
  fi
fi

hdiutil verify -quiet "$DMG"
(cd "$OUT" && shasum -a 256 "$(basename "$DMG")" > "$(basename "$DMG").sha256" && shasum -a 256 -c "$(basename "$DMG").sha256")
du -h "$DMG" | awk '{print "size: " $1}'
echo "dmg: $DMG"
