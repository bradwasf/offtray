#!/usr/bin/env bash
# Pre-publication secret and personal-data audit.
#
#   bash scripts/secret-audit.sh [--no-history]
#
# 1. gitleaks (if installed) over the full git history (all refs) and over the
#    files git would publish (tracked plus untracked files that are not
#    ignored), with the project config in .github/gitleaks.toml.
# 2. Custom checks over the same files, and over every line added in history:
#      home-path       absolute home-directory paths (/Users/<name>, /home/<name>)
#      private-ip      RFC 1918, CGNAT (100.64/10) and link-local IPv4 literals
#      tailnet-host    *.ts.net host names
#      key-material    PEM private keys and certificates, SSH public keys
#      vendor-token    well-known credential formats (cloud, GitHub, Google, Slack)
#      personal-email  e-mail addresses outside the reserved example domains
#      sensitive-file  .env files, databases and WAL files, key/cert/keychain
#                      files, OAuth client or token JSON, anything under
#                      .private/, and build artifacts (*.dmg, *.app/, ...)
#      dist-sourcemap  source maps in apps/web/dist (when it exists)
#      dist-path       absolute local paths or sourceMappingURL in apps/web/dist
#
# Known benign matches are listed with a justification in
# scripts/secret-audit.allowlist. Exit status: 0 clean, 1 findings, 2 error.
# Findings for key material and tokens never print the matched text.
#
# The script reads files only; it changes no git state and makes no network
# requests.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ALLOWLIST="$ROOT/scripts/secret-audit.allowlist"
GITLEAKS_CONFIG="$ROOT/.github/gitleaks.toml"
HISTORY=1
for arg in "$@"; do
  case "$arg" in
    --no-history) HISTORY=0 ;;
    -h | --help)
      sed -n '2,26p' "$0"
      exit 0
      ;;
    *)
      echo "secret-audit: unknown argument $arg" >&2
      exit 2
      ;;
  esac
done

cd "$ROOT" || exit 2

# Byte-wise matching: every pattern below is ASCII, and regular expression
# matching in a UTF-8 locale is many times slower with GNU grep and glibc
# (the first run on a Linux runner did not finish in 20 minutes).
export LC_ALL=C

# Progress with timestamps, on runners only: shows which phase is slow.
phase() {
  [[ -n "${CI:-}" ]] && echo "secret-audit: [$(date -u +%H:%M:%S)] $1" >&2
  return 0
}
git rev-parse --is-inside-work-tree >/dev/null 2>&1 || {
  echo "secret-audit: not a git work tree" >&2
  exit 2
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

FINDINGS="$TMP/findings"
ALLOWED="$TMP/allowed"
: >"$FINDINGS"
: >"$ALLOWED"

# ---------------------------------------------------------------- allowlist
ALLOW_CHECKS="$TMP/allow.checks"
ALLOW_GLOBS="$TMP/allow.globs"
: >"$ALLOW_CHECKS"
: >"$ALLOW_GLOBS"
if [[ -f "$ALLOWLIST" ]]; then
  lineno=0
  while IFS= read -r line || [[ -n "$line" ]]; do
    lineno=$((lineno + 1))
    [[ -z "${line// /}" || "$line" =~ ^[[:space:]]*# ]] && continue
    if [[ ! "$line" =~ ^([a-z-]+)[[:space:]]+([^[:space:]]+)[[:space:]]+#[[:space:]]*(.+)$ ]]; then
      echo "secret-audit: allowlist line $lineno needs '<check-id> <path-glob> # <justification>'" >&2
      exit 2
    fi
    printf '%s\n' "${BASH_REMATCH[1]}" >>"$ALLOW_CHECKS"
    printf '%s\n' "${BASH_REMATCH[2]}" >>"$ALLOW_GLOBS"
  done <"$ALLOWLIST"
fi

is_allowed() { # check path
  local check="$1" path="$2" c g
  exec 3<"$ALLOW_CHECKS" 4<"$ALLOW_GLOBS"
  while IFS= read -r c <&3 && IFS= read -r g <&4; do
    # shellcheck disable=SC2053 # glob match is intended
    if [[ "$c" == "$check" && "$path" == $g ]]; then
      exec 3<&- 4<&-
      return 0
    fi
  done
  exec 3<&- 4<&-
  return 1
}

# record <check> <location> <path> <detail>
record() {
  local check="$1" location="$2" path="$3" detail="$4"
  if is_allowed "$check" "$path"; then
    printf '%-15s %s\n' "$check" "$location" >>"$ALLOWED"
  else
    printf '%-15s %s  %s\n' "$check" "$location" "$detail" >>"$FINDINGS"
  fi
}

# ------------------------------------------------------------------ patterns
# Extended regular expressions (POSIX ERE, no \b): explicit boundaries.
OCT='(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])'
RE_PRIVATE_IP="(^|[^0-9.])((10\.$OCT|172\.(1[6-9]|2[0-9]|3[01])|192\.168|169\.254)\.$OCT\.$OCT|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.$OCT\.$OCT)([^0-9.]|$)"
RE_HOME='(/Users/[A-Za-z0-9._-]+|/home/[a-z_][a-z0-9_.-]*/|[Cc]:\\{1,2}Users\\{1,2}[A-Za-z0-9._ -]+)'
RE_TAILNET='[A-Za-z0-9-]+\.ts\.net([^A-Za-z0-9-]|$)'
RE_KEY='-----BEGIN ([A-Z0-9]+ )*(PRIVATE KEY|CERTIFICATE)-----|ssh-(rsa|ed25519|dss) AAAA|ecdsa-sha2-nistp[0-9]+ AAAA'
RE_TOKEN='AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{40,}|xox[abprs]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{35}|ya29\.[0-9A-Za-z_-]{20,}|GOCSPX-[0-9A-Za-z_-]{20,}|sk-[A-Za-z0-9]{32,}'
RE_EMAIL='[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}'
# Reserved (RFC 2606 / RFC 6761) and other benign address-like tokens.
RE_EMAIL_OK='@([A-Za-z0-9-]+\.)*(example\.(com|org|net)|example|test|invalid|localhost)$|^[^@]*@[0-9]+x\.(png|jpg|jpeg|gif|webp)$|@users\.noreply\.github\.com$'
RE_SENSITIVE_FILE='(^|/)(\.env(\..+)?|.*\.(db|db-wal|db-shm|db-journal|sqlite|sqlite3|pem|key|p8|p12|pfx|mobileprovision|keychain|keychain-db)|credentials[^/]*\.json|client_secret[^/]*\.json|token[^/]*\.json)$'
# Build artifacts (disk images, installers, app bundles) and key directories.
RE_ARTIFACT_FILE='(^|/)([^/]+\.(dmg|pkg|ipa|msi|exe)|[^/]+\.app/.*|[^/]+\.keys/.*)$'
sensitive_kind() { # path -> prints a reason, or nothing
  local f="$1"
  if [[ "$f" == .private/* ]]; then
    echo "file under .private/"
  elif [[ "$f" =~ $RE_SENSITIVE_FILE && "$f" != *.env.example ]]; then
    echo "sensitive file type (env, database, key, certificate, token)"
  elif [[ "$f" =~ $RE_ARTIFACT_FILE ]]; then
    echo "build artifact or key directory"
  fi
}

# Files git would publish: tracked + untracked-but-not-ignored.
PUBLISH_LIST="$TMP/publish.list"
git ls-files -co --exclude-standard >"$PUBLISH_LIST"

# ---------------------------------------------------------- 1. gitleaks
phase "gitleaks"
GITLEAKS_STATUS="skipped (gitleaks not installed; https://github.com/gitleaks/gitleaks)"
if command -v gitleaks >/dev/null 2>&1; then
  GITLEAKS_STATUS="ok"
  cfg=()
  [[ -f "$GITLEAKS_CONFIG" ]] && cfg=(--config "$GITLEAKS_CONFIG")
  if [[ "$HISTORY" == 1 ]]; then
    if ! gitleaks git --no-banner --redact --log-level warn ${cfg[@]+"${cfg[@]}"} "$ROOT" >"$TMP/gl-history.txt" 2>&1; then
      GITLEAKS_STATUS="FINDINGS"
      record gitleaks "git history (all refs)" "-" "run: gitleaks git --redact ${cfg[*]-} ."
      sed 's/^/    /' "$TMP/gl-history.txt" >>"$FINDINGS"
    fi
  fi
  # Copy exactly the publishable files, so ignored build output and
  # node_modules are neither scanned nor reported.
  mkdir -p "$TMP/tree"
  while IFS= read -r f; do
    [[ -f "$f" ]] || continue
    mkdir -p "$TMP/tree/$(dirname "$f")"
    cp -p "$f" "$TMP/tree/$f"
  done <"$PUBLISH_LIST"
  if ! gitleaks dir --no-banner --redact --log-level warn ${cfg[@]+"${cfg[@]}"} "$TMP/tree" >"$TMP/gl-tree.txt" 2>&1; then
    GITLEAKS_STATUS="FINDINGS"
    record gitleaks "working tree" "-" "run: gitleaks dir --redact ${cfg[*]-} <publishable files>"
    sed "s#$TMP/tree/##g; s/^/    /" "$TMP/gl-tree.txt" >>"$FINDINGS"
  fi
fi

# ------------------------------------------------- 2a. sensitive file names
phase "file names"
while IFS= read -r f; do
  reason="$(sensitive_kind "$f")"
  [[ -n "$reason" ]] && record sensitive-file "$f" "$f" "$reason (would be published)"
done <"$PUBLISH_LIST"

if [[ "$HISTORY" == 1 ]]; then
  git log --all --format='@@%h' --name-only --diff-filter=AMR 2>/dev/null |
    awk '/^@@/ { c = substr($0, 3); next } NF { print c "\t" $0 }' | sort -u -k2,2 >"$TMP/hist-files"
  while IFS=$'\t' read -r commit f; do
    reason="$(sensitive_kind "$f")"
    [[ -n "$reason" ]] && record sensitive-file "history $commit:$f" "$f" "$reason (in history)"
  done <"$TMP/hist-files"
fi

# ---------------------------------------------- 2b. content of publishable files
# Plain grep over the publishable files, not `git grep -E`: git matches with
# the C library's regex functions, and glibc's need many minutes for the
# megabyte-long lines of the fixture packs. grep's own matcher is linear.
# -I skips binary files.
PUBLISH_NO_LOCK="$TMP/publish.nolock.list"
grep -vx 'pnpm-lock.yaml' "$PUBLISH_LIST" >"$PUBLISH_NO_LOCK" || true

grep_files() { # grep-mode(-E|-F) pattern list -> path:line:text
  local mode="$1" pattern="$2" list="$3"
  [[ -s "$list" ]] || return 0
  tr '\n' '\0' <"$list" | xargs -0 grep -nIH "$mode" -e "$pattern" -- 2>/dev/null
  return 0
}

# The first match of a pattern in a line, for the report. The line is split
# into short tokens first, so the exact-match search (slow in some regex
# implementations) never runs over a megabyte-long line.
first_match() { # regex text
  local found
  found="$(printf '%s\n' "$2" | tr ' \t",;()<>' '\n' | grep -E -e "$1" | head -1 |
    grep -oE -e "$1" | head -1 | cut -c1-80)"
  printf '%s' "${found:-[match]}"
}

grep_tree() { # check regex redact(0|1) list
  local check="$1" regex="$2" redact="$3" list="$4"
  grep_files -E "$regex" "$list" |
    while IFS= read -r hit; do
      local path="${hit%%:*}" rest="${hit#*:}"
      local ln="${rest%%:*}" text="${rest#*:}"
      local detail
      if [[ "$redact" == 1 ]]; then
        detail="[match redacted]"
      else
        detail="$(first_match "$regex" "$text")"
      fi
      record "$check" "$path:$ln" "$path" "$detail"
    done
}

phase "tree: content patterns"
grep_tree home-path "$RE_HOME" 0 "$PUBLISH_LIST"
grep_tree private-ip "$RE_PRIVATE_IP" 0 "$PUBLISH_NO_LOCK"
grep_tree tailnet-host "$RE_TAILNET" 0 "$PUBLISH_LIST"
grep_tree key-material "$RE_KEY" 1 "$PUBLISH_LIST"
grep_tree vendor-token "$RE_TOKEN" 1 "$PUBLISH_LIST"

# A fixed-string search finds the lines with an "@"; each is then cut into
# tokens of address characters, and the address pattern runs on those.
phase "tree: e-mail addresses"
grep_files -F '@' "$PUBLISH_NO_LOCK" |
  while IFS= read -r hit; do
    path="${hit%%:*}"
    rest="${hit#*:}"
    ln="${rest%%:*}"
    text="${rest#*:}"
    while IFS= read -r addr; do
      [[ -z "$addr" ]] && continue
      if ! printf '%s\n' "$addr" | grep -qiE -e "$RE_EMAIL_OK"; then
        record personal-email "$path:$ln" "$path" "$addr"
      fi
    done < <(printf '%s\n' "$text" | tr -c 'A-Za-z0-9._%+@-' '\n' | grep -F '@' |
      grep -oE -e "$RE_EMAIL" | sort -u)
  done

# ------------------------------------------------ 2c. lines added in history
phase "history: added lines"
if [[ "$HISTORY" == 1 ]]; then
  git log --all -p --no-color --no-ext-diff --format='@@COMMIT %h' 2>/dev/null |
    awk '
      /^@@COMMIT / { c = $2; next }
      /^\+\+\+ b\// { f = substr($0, 7); next }
      /^\+\+\+ / { f = "-"; next }
      /^\+/ { print c "\t" f "\t" substr($0, 2) }
    ' >"$TMP/hist-added"
  hist_check() { # check regex redact
    local check="$1" regex="$2" redact="$3"
    grep -E -e "$regex" "$TMP/hist-added" 2>/dev/null | sort -u -t$'\t' -k2,3 |
      while IFS=$'\t' read -r commit path text; do
        [[ "$path" == pnpm-lock.yaml && "$check" == private-ip ]] && continue
        local detail
        if [[ "$redact" == 1 ]]; then
          detail="[match redacted]"
        else
          detail="$(first_match "$regex" "$text")"
        fi
        record "$check" "history $commit:$path" "$path" "$detail"
      done
  }
  hist_check home-path "$RE_HOME" 0
  hist_check private-ip "$RE_PRIVATE_IP" 0
  hist_check tailnet-host "$RE_TAILNET" 0
  hist_check key-material "$RE_KEY" 1
  hist_check vendor-token "$RE_TOKEN" 1
fi

# ------------------------------------------- 2d. built web UI (if present)
phase "built web UI"
# The published server embeds apps/web/dist: it must carry no source maps and
# no absolute paths of the machine that built it.
DIST="$ROOT/apps/web/dist"
DIST_STATUS="not present (skipped)"
if [[ -d "$DIST" ]]; then
  DIST_STATUS="checked"
  while IFS= read -r f; do
    record dist-sourcemap "apps/web/dist/${f#"$DIST"/}" "apps/web/dist/${f#"$DIST"/}" "source map in the built UI"
  done < <(find "$DIST" -type f \( -name '*.map' -o -name '*.js.map' \) | sort)
  while IFS= read -r hit; do
    rel="${hit%%:*}"
    rel="apps/web/dist/${rel#"$DIST"/}"
    record dist-path "$rel" "$rel" "absolute local path or sourceMappingURL in the built UI"
  done < <(grep -rIlE -e '/Users/[A-Za-z0-9._-]+|/home/[a-z_][a-z0-9_.-]*/|/private/var/|/Volumes/|[Cc]:\\{1,2}Users|sourceMappingURL=' "$DIST" 2>/dev/null | sed 's/$/:/' | sort)
fi

# ------------------------------------------------------------------- report
echo "secret-audit: scanned $(wc -l <"$PUBLISH_LIST" | tr -d ' ') publishable file(s)$([[ "$HISTORY" == 1 ]] && echo " and $(git rev-list --all | wc -l | tr -d ' ') commit(s) on all refs")"
echo "secret-audit: gitleaks: $GITLEAKS_STATUS"
echo "secret-audit: apps/web/dist: $DIST_STATUS"
allowed_count=$(sort -u "$ALLOWED" | wc -l | tr -d ' ')
echo "secret-audit: $allowed_count allowlisted match location(s) (see scripts/secret-audit.allowlist)"
if [[ -s "$FINDINGS" ]]; then
  echo "secret-audit: FINDINGS:"
  sort -u "$FINDINGS" | sed 's/^/  /'
  exit 1
fi
echo "secret-audit: no findings"
exit 0
