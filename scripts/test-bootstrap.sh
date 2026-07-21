#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${1:-windocker/controller:ci}"

docker run --rm -i \
  --entrypoint bash \
  -e WINDOCKER_DATA_ROOT=/tmp/windocker-bootstrap-test/state \
  -e WINDOCKER_MEDIA_ROOT=/tmp/windocker-bootstrap-test/media/catalog \
  -v "$ROOT/deploy/bootstrap-private.sh:/source/bootstrap-private.sh:ro" \
  "$IMAGE" -lc '
    set -euo pipefail
    mkdir -p /work
    cp /source/bootstrap-private.sh /work/bootstrap-private.sh
    cd /work
    if ! printf "%s\n" \
      admin@example.com \
      "Test administrator" \
      temporary-password-123 \
      aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa \
      bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb \
      tunnel-token-placeholder \
      | ./bootstrap-private.sh >/tmp/bootstrap.log 2>&1
    then
      cat /tmp/bootstrap.log >&2
      exit 1
    fi
    test -s .env
    test -s certs/private.key
    test -s certs/private.crt
    test -d /tmp/windocker-bootstrap-test/state/instances
    test -d /tmp/windocker-bootstrap-test/media/catalog
    grep -q "Server-demo configuration created without starting any container" /tmp/bootstrap.log
  '

echo "[ready] bootstrap handles previously nonexistent nested storage paths"
