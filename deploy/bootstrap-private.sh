#!/usr/bin/env bash
set -euo pipefail
umask 077

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$ROOT/.env"
HOSTNAME_VALUE="${1:-windocker.local}"
DATA_ROOT_VALUE="${2:-/var/lib/windocker}"

if [[ ! "$HOSTNAME_VALUE" =~ ^[A-Za-z0-9]([A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$ ]] \
  || [[ "$HOSTNAME_VALUE" == *..* ]]; then
  echo "Hostname must be a valid DNS name or IPv4 address without spaces or shell characters." >&2
  exit 1
fi
if [[ "$DATA_ROOT_VALUE" != /* || "$DATA_ROOT_VALUE" == "/" || "$DATA_ROOT_VALUE" == *$'\n'* || "$DATA_ROOT_VALUE" == *$'\r'* ]]; then
  echo "Data root must be an absolute path other than /." >&2
  exit 1
fi

if [[ -e "$ENV_FILE" ]]; then
  echo "Refusing to replace existing $ENV_FILE" >&2
  exit 1
fi
if [[ -e "$ROOT/certs/private.key" || -e "$ROOT/certs/private.crt" ]]; then
  echo "Refusing to replace an existing private-preview certificate." >&2
  exit 1
fi
if ! command -v openssl >/dev/null 2>&1; then
  echo "OpenSSL is required to generate private-preview credentials and a certificate." >&2
  exit 1
fi

read -r -p "Bootstrap administrator username [admin]: " ADMIN_USERNAME
ADMIN_USERNAME="${ADMIN_USERNAME:-admin}"
if [[ ! "$ADMIN_USERNAME" =~ ^[A-Za-z0-9][A-Za-z0-9._-]{2,63}$ ]]; then
  echo "Administrator username must be 3-64 letters, numbers, dots, dashes, or underscores." >&2
  exit 1
fi
read -r -s -p "Bootstrap administrator password (12+ characters): " ADMIN_PASSWORD
echo
if (( ${#ADMIN_PASSWORD} < 12 )); then
  echo "Password must contain at least 12 characters." >&2
  exit 1
fi

MASTER_KEY="$(openssl rand -base64 32 | tr -d '\n')"
JSON_SECRET="$(openssl rand -hex 16)"
mkdir -p "$ROOT/certs" "$DATA_ROOT_VALUE/instances" "$DATA_ROOT_VALUE/inbox"
chmod 0700 "$DATA_ROOT_VALUE" "$DATA_ROOT_VALUE/instances" "$DATA_ROOT_VALUE/inbox"
if [[ "$HOSTNAME_VALUE" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]]; then
  IFS=. read -r octet1 octet2 octet3 octet4 <<< "$HOSTNAME_VALUE"
  for octet in "$octet1" "$octet2" "$octet3" "$octet4"; do
    if (( 10#$octet > 255 )); then
      echo "IPv4 hostname contains an octet outside 0-255." >&2
      exit 1
    fi
  done
  CERT_SAN="IP:$HOSTNAME_VALUE"
else
  CERT_SAN="DNS:$HOSTNAME_VALUE"
fi
openssl req -x509 -newkey rsa:3072 -sha256 -days 365 -nodes \
  -keyout "$ROOT/certs/private.key" -out "$ROOT/certs/private.crt" \
  -subj "/CN=$HOSTNAME_VALUE" -addext "subjectAltName=$CERT_SAN"
chmod 0600 "$ROOT/certs/private.key"

dotenv_quote() {
  local value="${1//\'/\\\'}"
  printf "'%s'" "$value"
}

{
  printf 'WINDOCKER_HOSTNAME=%s\n' "$(dotenv_quote "$HOSTNAME_VALUE")"
  echo "WINDOCKER_BIND_ADDRESS=0.0.0.0"
  printf 'WINDOCKER_DATA_ROOT=%s\n' "$(dotenv_quote "$DATA_ROOT_VALUE")"
  printf 'WINDOCKER_BOOTSTRAP_USERNAME=%s\n' "$(dotenv_quote "$ADMIN_USERNAME")"
  printf 'WINDOCKER_BOOTSTRAP_PASSWORD=%s\n' "$(dotenv_quote "$ADMIN_PASSWORD")"
  echo "WINDOCKER_MASTER_KEY=$MASTER_KEY"
  echo "GUACAMOLE_JSON_SECRET=$JSON_SECRET"
  echo "RUST_LOG=windocker_gui_lib=info,tower_http=info"
} > "$ENV_FILE"
chmod 0600 "$ENV_FILE"

echo "Private preview configuration created."
echo "Add '$HOSTNAME_VALUE' to local DNS (or each tester's hosts file), then run:"
echo "  docker compose --env-file $ENV_FILE -f $ROOT/compose.yaml up -d --build"
echo "After the first successful login, remove the two WINDOCKER_BOOTSTRAP_* lines from $ENV_FILE, then recreate the controller:"
echo "  docker compose --env-file $ENV_FILE -f $ROOT/compose.yaml up -d --force-recreate controller"
