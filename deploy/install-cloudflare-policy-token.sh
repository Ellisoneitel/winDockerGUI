#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$ROOT/.env"

if [[ $EUID -ne 0 ]]; then
  echo "Run this command with sudo so the API token can remain root-owned." >&2
  exit 1
fi
if [[ ! -f "$ENV_FILE" || -L "$ENV_FILE" ]]; then
  echo "Missing regular $ENV_FILE; run bootstrap-private.sh first." >&2
  exit 1
fi
if ! command -v python3 >/dev/null; then
  echo "python3 is required to read the deployment data path safely." >&2
  exit 1
fi

DATA_ROOT="$(python3 - "$ENV_FILE" <<'PY'
import shlex
import sys

value = "/var/lib/windocker-v21-demo"
with open(sys.argv[1], encoding="utf-8") as handle:
    for raw_line in handle:
        if not raw_line.startswith("WINDOCKER_DATA_ROOT="):
            continue
        fields = shlex.split(raw_line.split("=", 1)[1].strip(), comments=False, posix=True)
        if len(fields) != 1:
            raise SystemExit("WINDOCKER_DATA_ROOT is not one valid dotenv value")
        value = fields[0]
if not value.startswith("/") or value == "/" or "\n" in value:
    raise SystemExit("WINDOCKER_DATA_ROOT must be an absolute directory other than /")
print(value)
PY
)"
TOKEN_FILE="$DATA_ROOT/secrets/cloudflare-access-policy-token"

read -r -p "Cloudflare Account ID (32 hexadecimal characters): " ACCOUNT_ID
read -r -p "Initial synchronization mode [observe]: " SYNC_MODE
SYNC_MODE="${SYNC_MODE:-observe}"
read -r -s -p "Scoped Cloudflare Access policy API token: " API_TOKEN
echo

if [[ ! "$ACCOUNT_ID" =~ ^[[:xdigit:]]{32}$ ]]; then
  echo "The Account ID must contain exactly 32 hexadecimal characters." >&2
  exit 1
fi
if [[ "$SYNC_MODE" != "observe" && "$SYNC_MODE" != "manage" ]]; then
  echo "Initial mode must be observe or manage. Observe is strongly recommended first." >&2
  exit 1
fi
if (( ${#API_TOKEN} < 20 || ${#API_TOKEN} > 4096 )) || [[ "$API_TOKEN" =~ [[:space:]] ]]; then
  echo "The token must be one opaque value without whitespace." >&2
  exit 1
fi

install -d -o root -g root -m 0700 "$DATA_ROOT/secrets"
token_tmp="$(mktemp "$DATA_ROOT/secrets/.cloudflare-token.XXXXXX")"
env_tmp="$(mktemp "$ROOT/.env.cloudflare.XXXXXX")"
cleanup() {
  rm -f -- "$token_tmp" "$env_tmp"
  unset API_TOKEN
}
trap cleanup EXIT
printf '%s\n' "$API_TOKEN" > "$token_tmp"
chown root:root "$token_tmp"
chmod 0600 "$token_tmp"
mv -f -- "$token_tmp" "$TOKEN_FILE"

env_uid="$(stat -c '%u' "$ENV_FILE")"
env_gid="$(stat -c '%g' "$ENV_FILE")"
awk '!/^WINDOCKER_CF_SYNC_MODE=/ && !/^WINDOCKER_CF_ACCOUNT_ID=/' "$ENV_FILE" > "$env_tmp"
{
  printf "WINDOCKER_CF_SYNC_MODE='%s'\n" "$SYNC_MODE"
  printf "WINDOCKER_CF_ACCOUNT_ID='%s'\n" "$ACCOUNT_ID"
} >> "$env_tmp"
if ! grep -q '^WINDOCKER_CF_SYNC_INTERVAL_SECONDS=' "$env_tmp"; then
  echo "WINDOCKER_CF_SYNC_INTERVAL_SECONDS='60'" >> "$env_tmp"
fi
chown "$env_uid:$env_gid" "$env_tmp"
chmod 0600 "$env_tmp"
mv -f -- "$env_tmp" "$ENV_FILE"

unset API_TOKEN
trap - EXIT
echo "Installed the root-only token and configured $SYNC_MODE mode."
echo "No API request was made and no container was started."
echo "Run: sudo $ROOT/preflight-server-demo.sh"
