#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

on_unexpected_error() {
  local status=$?
  local line="${BASH_LINENO[0]:-unknown}"
  echo "Bootstrap stopped unexpectedly near line $line (exit $status). No service was started." >&2
  exit "$status"
}
trap on_unexpected_error ERR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$ROOT/.env"
DATA_ROOT="${WINDOCKER_DATA_ROOT:-/var/lib/windocker-v21-demo}"
MEDIA_ROOT="${WINDOCKER_MEDIA_ROOT:-/srv/windocker-v21-demo/media}"
LOCAL_HOST="${WINDOCKER_LOCAL_ADMIN_HOST:-10.0.0.148}"
ADMIN_HOST="${WINDOCKER_ADMIN_HOST:-admin-vms.ellisoneitel.com}"
FELLOW_HOST="${WINDOCKER_FELLOW_HOST:-vms.ellisoneitel.com}"
TEAM_DOMAIN="${WINDOCKER_CF_TEAM_DOMAIN:-https://ellisoneitel.cloudflareaccess.com}"

if [[ $EUID -ne 0 ]]; then
  echo "Run this one-time bootstrap with sudo so it can create $DATA_ROOT and $MEDIA_ROOT." >&2
  exit 1
fi
if [[ -e "$ENV_FILE" ]]; then
  echo "Refusing to replace existing $ENV_FILE" >&2
  exit 1
fi
if [[ -e "$ROOT/certs/private.key" || -e "$ROOT/certs/private.crt" ]]; then
  echo "Refusing to replace an existing local fallback certificate." >&2
  exit 1
fi
for command in openssl findmnt; do
  command -v "$command" >/dev/null || { echo "$command is required" >&2; exit 1; }
done
if ! [[ "$LOCAL_HOST" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]]; then
  echo "WINDOCKER_LOCAL_ADMIN_HOST must be an IPv4 address." >&2
  exit 1
fi
for path in "$DATA_ROOT" "$MEDIA_ROOT"; do
  if [[ "$path" != /* || "$path" == / || "$path" == *$'\n'* ]]; then
    echo "Storage paths must be absolute directories other than /." >&2
    exit 1
  fi
done

read -r -p "Bootstrap administrator email: " ADMIN_EMAIL
read -r -p "Bootstrap administrator display name [Bootstrap administrator]: " ADMIN_DISPLAY
ADMIN_DISPLAY="${ADMIN_DISPLAY:-Bootstrap administrator}"
read -r -s -p "Temporary bootstrap password (12+ characters): " ADMIN_PASSWORD
echo
if [[ ! "$ADMIN_EMAIL" =~ ^[^[:space:]@]+@[^[:space:]@]+\.[^[:space:]@]+$ ]]; then
  echo "Enter a valid administrator email." >&2
  exit 1
fi
if (( ${#ADMIN_PASSWORD} < 12 )); then
  echo "Password must contain at least 12 characters." >&2
  exit 1
fi
read -r -p "Cloudflare admin Access audience tag: " ADMIN_AUD
read -r -p "Cloudflare fellow Access audience tag: " FELLOW_AUD
read -r -s -p "Cloudflare tunnel token: " TUNNEL_TOKEN
echo
if [[ ! "$ADMIN_AUD" =~ ^[A-Za-z0-9_-]{20,}$ || ! "$FELLOW_AUD" =~ ^[A-Za-z0-9_-]{20,}$ || -z "$TUNNEL_TOKEN" ]]; then
  echo "Both Access audience tags and the tunnel token are required." >&2
  exit 1
fi
if [[ "$ADMIN_AUD" == "$FELLOW_AUD" ]]; then
  echo "The administrator and fellow Access applications must have different audience tags." >&2
  exit 1
fi

existing_ancestor() {
  local path="$1"
  while [[ ! -e "$path" ]]; do
    local parent
    parent="$(dirname -- "$path")"
    if [[ "$parent" == "$path" ]]; then
      echo "Could not find an existing parent for $1" >&2
      return 1
    fi
    path="$parent"
  done
  printf '%s\n' "$path"
}

DATA_PROBE="$(existing_ancestor "$DATA_ROOT")"
MEDIA_PROBE="$(existing_ancestor "$MEDIA_ROOT")"
if ! DATA_FS="$(findmnt -n -o FSTYPE -T "$DATA_PROBE")"; then
  echo "Could not determine the filesystem for $DATA_ROOT using existing parent $DATA_PROBE" >&2
  exit 1
fi
if ! MEDIA_FS="$(findmnt -n -o FSTYPE -T "$MEDIA_PROBE")"; then
  echo "Could not determine the filesystem for $MEDIA_ROOT using existing parent $MEDIA_PROBE" >&2
  exit 1
fi
if [[ "$DATA_FS" == *mergerfs* || "$MEDIA_FS" == *mergerfs* ]]; then
  echo "Refusing to place demo data or media on mergerfs. Choose NVMe-backed paths." >&2
  exit 1
fi

MASTER_KEY="$(openssl rand -base64 32 | tr -d '\n')"
JSON_SECRET="$(openssl rand -hex 16)"
mkdir -p "$ROOT/certs" "$DATA_ROOT/instances" "$DATA_ROOT/secrets" "$MEDIA_ROOT"
chmod 0700 "$DATA_ROOT" "$DATA_ROOT/instances" "$DATA_ROOT/secrets" "$MEDIA_ROOT"
openssl req -x509 -newkey rsa:3072 -sha256 -days 365 -nodes \
  -keyout "$ROOT/certs/private.key" -out "$ROOT/certs/private.crt" \
  -subj "/CN=$LOCAL_HOST" -addext "subjectAltName=IP:$LOCAL_HOST"
chmod 0600 "$ROOT/certs/private.key"
chmod 0644 "$ROOT/certs/private.crt"

dotenv_quote() {
  local value="${1//\'/\'\\\'\'}"
  printf "'%s'" "$value"
}

{
  printf 'WINDOCKER_ADMIN_HOST=%s\n' "$(dotenv_quote "$ADMIN_HOST")"
  printf 'WINDOCKER_FELLOW_HOST=%s\n' "$(dotenv_quote "$FELLOW_HOST")"
  printf 'WINDOCKER_LOCAL_ADMIN_HOST=%s\n' "$(dotenv_quote "$LOCAL_HOST")"
  echo "WINDOCKER_LAN_CIDRS='10.0.0.0/24,127.0.0.1/32'"
  printf 'WINDOCKER_DATA_ROOT=%s\n' "$(dotenv_quote "$DATA_ROOT")"
  printf 'WINDOCKER_MEDIA_ROOT=%s\n' "$(dotenv_quote "$MEDIA_ROOT")"
  printf 'WINDOCKER_CF_TEAM_DOMAIN=%s\n' "$(dotenv_quote "$TEAM_DOMAIN")"
  printf 'WINDOCKER_CF_ADMIN_AUD=%s\n' "$(dotenv_quote "$ADMIN_AUD")"
  printf 'WINDOCKER_CF_FELLOW_AUD=%s\n' "$(dotenv_quote "$FELLOW_AUD")"
  echo "WINDOCKER_CF_SYNC_MODE='disabled'"
  echo "WINDOCKER_CF_ACCOUNT_ID=''"
  echo "WINDOCKER_CF_SYNC_INTERVAL_SECONDS='60'"
  printf 'CLOUDFLARE_TUNNEL_TOKEN=%s\n' "$(dotenv_quote "$TUNNEL_TOKEN")"
  printf 'WINDOCKER_BOOTSTRAP_EMAIL=%s\n' "$(dotenv_quote "$ADMIN_EMAIL")"
  printf 'WINDOCKER_BOOTSTRAP_DISPLAY_NAME=%s\n' "$(dotenv_quote "$ADMIN_DISPLAY")"
  printf 'WINDOCKER_BOOTSTRAP_PASSWORD=%s\n' "$(dotenv_quote "$ADMIN_PASSWORD")"
  echo "WINDOCKER_MASTER_KEY=$MASTER_KEY"
  echo "GUACAMOLE_JSON_SECRET=$JSON_SECRET"
  echo "RUST_LOG=windocker_gui_lib=info,tower_http=info"
} > "$ENV_FILE"
chmod 0600 "$ENV_FILE"
if [[ -n "${SUDO_UID:-}" && -n "${SUDO_GID:-}" ]]; then
  chown "$SUDO_UID:$SUDO_GID" "$ENV_FILE"
fi

echo "Server-demo configuration created without starting any container."
echo "Stage the ISO and .msix with:"
echo "  sudo $ROOT/stage-media.sh /home/ellisoneitel/docs $MEDIA_ROOT"
echo "Then run the read-only preflight:"
echo "  sudo $ROOT/preflight-server-demo.sh"
echo "Cloudflare policy automation remains disabled until its separate scoped token is installed."
