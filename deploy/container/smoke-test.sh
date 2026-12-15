#!/usr/bin/env bash
# Smoke test of the container image through the Compose example, on
# synthetic demo data. Used by the release workflow before an image is pushed,
# and by owners to check a host (Linux, rootful Docker with the Compose
# plugin; sudo is used only to give ./keys to UID 65532 and to compare key
# bytes against the logs).
#
#   deploy/container/smoke-test.sh [IMAGE]     # default: offtray-server:local
#
# Needs host port 127.0.0.1:8484 free. Everything happens in a temporary
# directory and a throwaway Compose project, removed at the end (volumes
# included). Prints one line per check; exits non-zero at the first failure.
set -euo pipefail

image="${1:-offtray-server:local}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "$(id -u)" = 0 ]; then sudo=(); else sudo=(sudo); fi
asroot() { ${sudo[@]+"${sudo[@]}"} "$@"; }
work="$(mktemp -d)"
project="offtray-smoke-$$"
compose=(docker compose --project-name "$project" --project-directory "$work" -f "$work/compose.yaml")

probe=""
cleanup() {
  if [ -n "$probe" ]; then docker rm -v "$probe" >/dev/null 2>&1 || true; fi
  "${compose[@]}" --profile init down --volumes --remove-orphans >/dev/null 2>&1 || true
  asroot rm -rf "$work"
}
trap cleanup EXIT

step() { printf '==> %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
ok() { printf '    ok  %s\n' "$*"; }

step "image $image"
docker image inspect "$image" >/dev/null 2>&1 || fail "image $image not found (build it: docker build -t $image .)"
user="$(docker image inspect -f '{{.Config.User}}' "$image")"
[ "$user" = "65532:65532" ] || fail "image user is '$user', expected 65532:65532"
ok "image runs as 65532:65532"
docker image inspect -f '{{json .Config.Healthcheck}}' "$image" | grep -q healthcheck || fail "image has no HEALTHCHECK"
ok "image declares a HEALTHCHECK"

# Init bind-mounts the host key directory, but the running service mounts
# individual secrets. Inspect the image's own directory before starting it.
probe="$(docker create --network none "$image")"
for dir in /run/offtray-keys /data /backups; do
  # The tar stream retains container IDs. GNU tar shows UID/GID together,
  # while bsdtar prints the link count and then UID and GID separately.
  if ! docker cp "$probe:$dir" - | tar --numeric-owner -tvf - | awk '
    NR == 1 && $1 == "drwx------" && ($2 == "65532/65532" || ($3 == "65532" && $4 == "65532")) { ok = 1 }
    END { exit !ok }
  '; then
    fail "$dir must be owned by 65532:65532 with mode 0700 in the image"
  fi
  ok "$dir is private to the service user"
done
docker rm -v "$probe" >/dev/null
probe=""

step "compose project in $work"
sed "s|image: offtray-server:local|image: $image|" "$here/compose.yaml" > "$work/compose.yaml"
asroot install -d -m 0700 -o 65532 -g 65532 "$work/keys"

step "init (demo data)"
"${compose[@]}" --profile init run --rm offtray-init \
  init --data-dir /data --key-dir /run/offtray-keys --listen 0.0.0.0:8484 --allow-non-loopback --demo
for f in database.key blob.key server-secret.key secret-store.key; do
  asroot test -s "$work/keys/$f" || fail "init did not create keys/$f"
done
ok "four key files in ./keys, outside the data volume"
if "${compose[@]}" --profile init run --rm offtray-init >/dev/null 2>&1; then
  fail "a second init succeeded; it must refuse to overwrite"
fi
ok "a second init refuses to overwrite"

step "up"
"${compose[@]}" up -d offtray
cid="$("${compose[@]}" ps -q offtray)"
[ -n "$cid" ] || fail "no container"
health=""
for _ in $(seq 1 60); do
  health="$(docker inspect -f '{{.State.Health.Status}}' "$cid")"
  [ "$health" = healthy ] && break
  sleep 2
done
if [ "$health" != healthy ]; then
  "${compose[@]}" logs offtray >&2 || true
  fail "container health is '$health' after 120 s"
fi
ok "Docker reports the container healthy (offtray-server healthcheck)"

if command -v curl >/dev/null 2>&1; then
  body="$(curl -fsS --max-time 5 http://127.0.0.1:8484/healthz)"
  [ "$body" = '{"status":"ok"}' ] || fail "/healthz from the host answered '$body'"
  ok "/healthz from the host on 127.0.0.1:8484"
fi
"${compose[@]}" exec -T offtray offtray-server healthcheck --data-dir /data
ok "healthcheck inside the container"

step "hardening"
check_inspect() { # format expected label
  local got
  got="$(docker inspect -f "$1" "$cid")"
  [ "$got" = "$2" ] || fail "$3: got '$got', expected '$2'"
  ok "$3"
}
check_inspect '{{.Config.User}}' '65532:65532' "runs as UID/GID 65532"
check_inspect '{{.HostConfig.ReadonlyRootfs}}' 'true' "read-only root filesystem"
check_inspect '{{.HostConfig.Privileged}}' 'false' "not privileged"
check_inspect '{{json .HostConfig.CapDrop}}' '["ALL"]' "every capability dropped"
check_inspect '{{json .HostConfig.CapAdd}}' 'null' "no capability added"
check_inspect '{{json .HostConfig.SecurityOpt}}' '["no-new-privileges:true"]' "no new privileges"
# shellcheck disable=SC2016 # a Go template, not shell
check_inspect '{{range $p, $b := .HostConfig.PortBindings}}{{range $b}}{{.HostIp}}:{{.HostPort}}->{{$p}} {{end}}{{end}}' '127.0.0.1:8484->8484/tcp ' "port published on host loopback only"
check_inspect '{{.HostConfig.PidsLimit}}' '64' "pids limit"
check_inspect '{{.HostConfig.Memory}}' '536870912' "memory limit 512 MiB"
check_inspect '{{.HostConfig.NanoCpus}}' '1000000000' "CPU limit 1"
if docker inspect -f '{{range .Mounts}}{{.Source}} {{end}}' "$cid" | grep -q 'docker.sock'; then
  fail "the Docker socket is mounted"
fi
ok "no Docker socket"
out="$("${compose[@]}" exec -T offtray offtray-server init --data-dir /smoke-rootfs-probe 2>&1 || true)"
case "$out" in
  *"Read-only file system"*) ok "writing outside /data fails (read-only root filesystem)" ;;
  *) fail "expected a read-only root filesystem error, got: $out" ;;
esac
"${compose[@]}" exec -T offtray offtray-server doctor --data-dir /data >/dev/null \
  || fail "doctor reported a problem (key or data permissions)"
ok "doctor: permissions, keys and the encrypted database are in order"

step "setup code and backup"
out="$("${compose[@]}" exec -T offtray offtray-server setup-code --data-dir /data 2>&1)"
case "$out" in
  *setup-code.txt*) ok "setup-code without a terminal writes the private file, prints only its path" ;;
  *) fail "unexpected setup-code output" ;;
esac
"${compose[@]}" exec -T offtray offtray-server backup --data-dir /data --out /backups/smoke >/dev/null 2>&1 \
  || fail "backup failed"
"${compose[@]}" exec -T offtray offtray-server doctor --data-dir /data --backup /backups/smoke >/dev/null \
  || fail "doctor --backup failed"
ok "backup into the backups volume, checked by doctor"

step "SIGTERM"
"${compose[@]}" stop -t 30 offtray >/dev/null
check_inspect '{{.State.ExitCode}}' '0' "clean exit (code 0) after SIGTERM"
logs="$("${compose[@]}" logs --no-color offtray 2>&1)"
grep -q 'Stopped\.' <<<"$logs" || fail "no 'Stopped.' in the logs"
ok "the server logged a graceful stop"
for f in database.key blob.key server-secret.key secret-store.key; do
  hex="$(asroot od -An -tx1 "$work/keys/$f" | tr -d ' \n')"
  if grep -qi "$hex" <<<"$logs"; then fail "key material of $f in the logs"; fi
done
ok "no key material in the logs"

step "all checks passed"
