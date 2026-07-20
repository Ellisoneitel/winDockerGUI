#!/usr/bin/env bash
set -euo pipefail

IMAGE="${1:-windocker/controller:ci}"
NAME="windocker-controller-test-$$"
VOLUME="windocker-controller-test-$$"
PASSWORD="Smoke-$(openssl rand -hex 12)"
NEW_PASSWORD="Changed-$(openssl rand -hex 12)"
MASTER_KEY="$(openssl rand -base64 32 | tr -d '\n')"
JSON_SECRET="$(openssl rand -hex 16)"

cleanup() {
  docker container stop "$NAME" >/dev/null 2>&1 || true
  docker container rm "$NAME" >/dev/null 2>&1 || true
  docker volume rm "$VOLUME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

device_args=()
if [[ -e /dev/kvm ]]; then
  device_args=(--device /dev/kvm)
fi

docker volume create "$VOLUME" >/dev/null
docker run -d --name "$NAME" \
  -p 127.0.0.1::3000 \
  "${device_args[@]}" \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v "$VOLUME:/data" \
  -e WINDOCKER_LISTEN=0.0.0.0:3000 \
  -e WINDOCKER_DATA_ROOT=/data \
  -e WINDOCKER_INSTANCES_ROOT=/data/instances \
  -e WINDOCKER_MEDIA_ROOT=/data/media \
  -e WINDOCKER_ADMIN_PUBLIC_BASE=http://127.0.0.1 \
  -e WINDOCKER_FELLOW_PUBLIC_BASE=http://fellow.invalid \
  -e WINDOCKER_ALLOW_INSECURE_HTTP=true \
  -e WINDOCKER_CLOUDFLARE_REQUIRED=false \
  -e WINDOCKER_ADMIN_HOST=127.0.0.1 \
  -e WINDOCKER_FELLOW_HOST=fellow.invalid \
  -e WINDOCKER_LOCAL_ADMIN_HOST=127.0.0.1 \
  -e WINDOCKER_LAN_CIDRS=127.0.0.0/8,172.16.0.0/12 \
  -e WINDOCKER_SECURE_COOKIE=false \
  -e WINDOCKER_REQUIRE_NETWORK_GUARD=false \
  -e WINDOCKER_MASTER_KEY="$MASTER_KEY" \
  -e GUACAMOLE_JSON_SECRET="$JSON_SECRET" \
  -e WINDOCKER_BOOTSTRAP_EMAIL=smoke-admin@example.com \
  -e WINDOCKER_BOOTSTRAP_DISPLAY_NAME='Smoke administrator' \
  -e WINDOCKER_BOOTSTRAP_PASSWORD="$PASSWORD" \
  "$IMAGE" >/dev/null

PORT="$(docker port "$NAME" 3000/tcp | sed -n '1s/.*://p')"
available=false
for _ in {1..30}; do
  if curl --fail --silent "http://127.0.0.1:$PORT/api/v1/healthz" | grep -q '"status":"ok"'; then
    available=true
    break
  fi
  sleep 1
done
if [[ "$available" != true ]]; then
  docker logs "$NAME"
  exit 1
fi

setup="$(curl --fail --silent "http://127.0.0.1:$PORT/api/v1/setup")"
grep -q '"initialized":true' <<< "$setup"

login="$(curl --silent --include \
  -H 'Content-Type: application/json' \
  --data "{\"email\":\"smoke-admin@example.com\",\"password\":\"$PASSWORD\"}" \
  "http://127.0.0.1:$PORT/api/v1/auth/admin/login")"
grep -q '200 OK' <<< "$login"
grep -q '"role":"admin"' <<< "$login"
cookie="$(awk -F': ' 'tolower($1)=="set-cookie" {split($2,p,";"); gsub("\\r","",p[1]); printf "%s%s", separator,p[1]; separator="; "}' <<< "$login")"
test -n "$cookie"

session="$(curl --fail --silent -H "Cookie: $cookie" "http://127.0.0.1:$PORT/api/v1/auth/session")"
grep -q '"role":"admin"' <<< "$session"
grep -q '"mustChangePassword":true' <<< "$session"
csrf="$(sed -n 's/.*windocker_csrf=\([^;]*\).*/\1/p' <<< "$cookie")"
curl --fail --silent \
  -H "Cookie: $cookie" \
  -H "X-WinDocker-CSRF: $csrf" \
  -H 'Content-Type: application/json' \
  --data "{\"currentPassword\":\"$PASSWORD\",\"newPassword\":\"$NEW_PASSWORD\"}" \
  "http://127.0.0.1:$PORT/api/v1/auth/admin/change-password" >/dev/null
inventory="$(curl --fail --silent -H "Cookie: $cookie" "http://127.0.0.1:$PORT/api/v1/admin/instances")"
test "$inventory" = '[]'

echo "[ready] packaged controller passed bootstrap, authentication, session, and inventory checks"
