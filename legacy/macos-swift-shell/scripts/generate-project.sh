#!/usr/bin/env bash
# Renders Generated/Identity.xcconfig from the repository's project.config.json
# (the single source of truth for identity) and generates MacShell.xcodeproj.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS="$(cd "$HERE/.." && pwd)"
REPO="$(cd "$MACOS/../.." && pwd)"

command -v xcodegen >/dev/null || { echo "error: xcodegen is required (brew install xcodegen)" >&2; exit 1; }

swift run --quiet --package-path "$MACOS/Packages/ShellKit" -c release shellkit-config \
  "$REPO/project.config.json" "$MACOS/Generated/Identity.xcconfig"
xcodegen generate --quiet --spec "$MACOS/project.yml" --project "$MACOS"
echo "generated $MACOS/MacShell.xcodeproj"
