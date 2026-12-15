#!/bin/bash
# Exercise the installed bundle as the launcher does, then invoke its binary
# directly to check the process exit code too. Both runs use disposable data.
set -euo pipefail

app="${1:-$(brew --prefix offtray)/Offtray.app}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
args=(--smoke-test --smoke-profile real)
failed=0
for launch in open direct; do
  report="$tmp/$launch.json"
  rc=0
  if [[ "$launch" == open ]]; then
    /usr/bin/open -n -W -g --stdout "$report" --stderr "$tmp/$launch.log" \
      "$app" --args "${args[@]}" || rc=$?
  else
    "$app/Contents/MacOS/Offtray" "${args[@]}" >"$report" 2>"$tmp/$launch.log" || rc=$?
  fi
  echo "Homebrew smoke ($launch) exit $rc"
  if [[ "$rc" != 0 ]]; then failed=1; fi

  # open reports launch success even if a check fails. Require one complete
  # report in either case. Never print raw details, stderr or parser errors.
  if ! jq -es '
    if length != 1 then error("expected one report") else .[0] end
    | {
        passed: (.passed | numbers),
        failed: (.failed | numbers),
        durationMs: (.durationMs | numbers),
        sandboxed: (.sandboxed == true),
        real: (.profile == "real"),
        sessionHttpStatus: ([.checks[] | select(.name == "api.desktopSession")
          | .detail | fromjson? | .status | numbers] | first),
        mailFrame: ([.checks[] | select(.name == "mailFrame.sandboxedWithoutScripts")
          | .detail | fromjson? | objects
          | {found: (.found == true), sandboxAttribute: (.sandboxAttribute == true),
             srcdoc: (.srcdoc == true), cspMeta: (.cspMeta == true),
             cspDefaultNone: (.cspDefaultNone == true)}] | first),
        failures: [.checks[] | select(.ok != true) | .name |
          if type == "string" and test("^[A-Za-z][A-Za-z0-9.]{0,79}\\z")
          then . else "unknown" end]
      },
      (.result == "pass" and .sandboxed == true and .profile == "real"
        and .developmentBuild == false and .buildKind == "source-release" and .failed == 0
        and (.checks | type == "array" and length >= 53 and all(.ok == true))
        and .passed == (.checks | length))
  ' "$report" 2>/dev/null; then
    echo "Homebrew smoke ($launch) failed or returned an invalid report" >&2
    failed=1
  fi
done
exit "$failed"
