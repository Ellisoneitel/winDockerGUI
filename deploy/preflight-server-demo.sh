#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$ROOT/.env"
PROJECT="windocker-v21-server-demo"
RESERVE_KIB=$((100 * 1024 * 1024))
[[ -r "$ENV_FILE" ]] || { echo "Missing or unreadable $ENV_FILE; run bootstrap-private.sh first." >&2; exit 1; }
set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a

failed=0
ready() { printf '[ready] %s\n' "$*"; }
blocked() { printf '[blocked] %s\n' "$*" >&2; failed=1; }

for command in docker findmnt realpath df awk find grep ss ip python3 stat; do
  if command -v "$command" >/dev/null; then ready "$command is available"; else blocked "$command is required"; fi
done
if (( failed )); then
  echo "Preflight cannot continue until required host commands are installed. Nothing was changed." >&2
  exit 1
fi

if docker version >/dev/null; then ready "Docker Engine is accessible"; else blocked "Docker Engine is not accessible"; fi
if docker compose version >/dev/null; then ready "Docker Compose v2 is available"; else blocked "Docker Compose v2 is unavailable"; fi
if [[ -r /dev/kvm && -w /dev/kvm ]]; then ready "/dev/kvm is readable and writable"; else blocked "/dev/kvm is not readable and writable"; fi

required_values=(
  WINDOCKER_ADMIN_HOST WINDOCKER_FELLOW_HOST WINDOCKER_LOCAL_ADMIN_HOST
  WINDOCKER_DATA_ROOT WINDOCKER_MEDIA_ROOT WINDOCKER_CF_TEAM_DOMAIN
  WINDOCKER_CF_ADMIN_AUD WINDOCKER_CF_FELLOW_AUD CLOUDFLARE_TUNNEL_TOKEN
  WINDOCKER_MASTER_KEY GUACAMOLE_JSON_SECRET
)
for variable in "${required_values[@]}"; do
  if [[ -n "${!variable:-}" ]]; then ready "$variable is configured"; else blocked "$variable is empty"; fi
done
if [[ "${WINDOCKER_CF_ADMIN_AUD:-}" == "${WINDOCKER_CF_FELLOW_AUD:-}" ]]; then
  blocked "administrator and fellow Access audience tags must differ"
fi
if [[ "${WINDOCKER_CF_TEAM_DOMAIN:-}" =~ ^https://[A-Za-z0-9-]+\.cloudflareaccess\.com/?$ ]]; then
  ready "Cloudflare team domain has the expected HTTPS form"
else
  blocked "WINDOCKER_CF_TEAM_DOMAIN must be an https://<team>.cloudflareaccess.com URL"
fi

CF_SYNC_MODE="${WINDOCKER_CF_SYNC_MODE:-disabled}"
if [[ "$CF_SYNC_MODE" == "disabled" || "$CF_SYNC_MODE" == "observe" || "$CF_SYNC_MODE" == "manage" ]]; then
  ready "Cloudflare policy synchronization mode is valid: $CF_SYNC_MODE"
else
  blocked "WINDOCKER_CF_SYNC_MODE must be disabled, observe, or manage"
fi
if [[ "$CF_SYNC_MODE" == "observe" || "$CF_SYNC_MODE" == "manage" ]]; then
  if [[ "${WINDOCKER_CF_ACCOUNT_ID:-}" =~ ^[[:xdigit:]]{32}$ ]]; then
    ready "Cloudflare Account ID is configured"
  else
    blocked "WINDOCKER_CF_ACCOUNT_ID must be the 32-character account ID"
  fi
  CF_TOKEN_FILE="${WINDOCKER_DATA_ROOT:-/var/lib/windocker-v21-demo}/secrets/cloudflare-access-policy-token"
  if [[ -f "$CF_TOKEN_FILE" && ! -L "$CF_TOKEN_FILE" ]]; then
    ready "Cloudflare policy token file exists as a regular file"
    token_mode="$(stat -c '%a' "$CF_TOKEN_FILE")"
    token_uid="$(stat -c '%u' "$CF_TOKEN_FILE")"
    if [[ "$token_mode" == "600" && "$token_uid" == "0" ]]; then
      ready "Cloudflare policy token is root-owned with mode 0600"
    else
      blocked "Cloudflare policy token must be root-owned with mode 0600"
    fi
  else
    blocked "Cloudflare policy token is missing; run install-cloudflare-policy-token.sh"
  fi
fi

if [[ -d "${WINDOCKER_DATA_ROOT:-}/instances" ]]; then ready "instance data directory exists"; else blocked "instance data directory is missing"; fi
if [[ -d "${WINDOCKER_MEDIA_ROOT:-}" ]]; then ready "media directory exists"; else blocked "media directory is missing"; fi

if [[ -d "${WINDOCKER_DATA_ROOT:-}" && -d "${WINDOCKER_MEDIA_ROOT:-}" ]]; then
  data_real="$(realpath "$WINDOCKER_DATA_ROOT")"
  media_real="$(realpath "$WINDOCKER_MEDIA_ROOT")"
  if [[ "$data_real" == "$media_real" || "$data_real" == "$media_real/"* || "$media_real" == "$data_real/"* ]]; then
    blocked "data and read-only media roots must not overlap"
  else
    ready "data and read-only media roots are disjoint"
  fi
  for path in "$data_real" "$media_real"; do
    filesystem="$(findmnt -n -o FSTYPE -T "$path")"
    source="$(findmnt -n -o SOURCE -T "$path")"
    if [[ "$filesystem" == *mergerfs* ]]; then
      blocked "$path is on mergerfs ($source)"
    else
      ready "$path uses $filesystem on $source (not mergerfs)"
    fi
    free_kib="$(df -Pk "$path" | awk 'NR==2 {print $4}')"
    if [[ "$free_kib" =~ ^[0-9]+$ ]] && (( free_kib >= RESERVE_KIB )); then
      ready "$path currently preserves the 100 GB free-space reserve"
    else
      blocked "$path has less than the required 100 GB free reserve"
    fi
  done
fi

if find "$WINDOCKER_MEDIA_ROOT" -maxdepth 1 -type f -iname '*.iso' -print -quit | grep -q .; then
  ready "at least one regular top-level ISO is staged"
else
  blocked "no regular top-level ISO is staged"
fi
if find "$WINDOCKER_MEDIA_ROOT" -maxdepth 1 -type f -iname '*.msix' -print -quit | grep -q .; then
  ready "at least one regular top-level .msix is staged"
else
  blocked "no regular top-level .msix is staged"
fi

if ip -o addr show | awk '{print $4}' | cut -d/ -f1 | grep -Fxq "$WINDOCKER_LOCAL_ADMIN_HOST"; then
  ready "local fallback IP $WINDOCKER_LOCAL_ADMIN_HOST exists on this host"
else
  blocked "$WINDOCKER_LOCAL_ADMIN_HOST is not assigned to this host"
fi

planned_containers=(
  windocker-v21-demo-controller windocker-v21-demo-guacamole windocker-v21-demo-guacd
  windocker-v21-demo-network-guard windocker-v21-demo-controller-socket
  windocker-v21-demo-ingress-socket windocker-v21-demo-ingress windocker-v21-demo-cloudflared
)
owned_ingress=false
for name in "${planned_containers[@]}"; do
  if ! docker container inspect "$name" >/dev/null 2>&1; then
    ready "container name is available: $name"
    continue
  fi
  owner="$(docker container inspect --format '{{index .Config.Labels "com.docker.compose.project"}}' "$name" 2>/dev/null || true)"
  if [[ "$owner" == "$PROJECT" ]]; then
    ready "existing container belongs to this demo project: $name"
    [[ "$name" == windocker-v21-demo-ingress ]] && owned_ingress=true
  else
    blocked "container name is owned by another project: $name"
  fi
done

if ss -H -ltn "sport = :8443" | grep -q .; then
  if [[ "$owned_ingress" == true ]]; then
    ready "TCP 8443 is already held by this demo ingress"
  else
    blocked "TCP port 8443 is already listening outside this demo project"
  fi
else
  ready "TCP port 8443 is available"
fi

declare -A planned_networks=(
  [windocker-v21-demo-control]=172.30.21.0/24
  [windocker-v21-demo-stream]=172.30.22.0/24
  [windocker-v21-demo-controller-socket]=172.30.23.0/24
  [windocker-v21-demo-ingress-socket]=172.30.24.0/24
  [windocker-v21-demo-edge]=172.30.25.0/24
  [windocker-v21-demo-identity-egress]=172.30.26.0/24
)
foreign_subnets=""
while IFS= read -r network_name; do
  [[ -n "$network_name" ]] || continue
  owner="$(docker network inspect --format '{{index .Labels "com.docker.compose.project"}}' "$network_name" 2>/dev/null || true)"
  subnets="$(docker network inspect --format '{{range .IPAM.Config}}{{println .Subnet}}{{end}}' "$network_name" 2>/dev/null || true)"
  if [[ -n "${planned_networks[$network_name]+yes}" ]]; then
    expected="${planned_networks[$network_name]}"
    if [[ "$owner" == "$PROJECT" ]] && grep -Fxq "$expected" <<< "$subnets"; then
      ready "existing network belongs to this demo with expected subnet: $network_name"
    else
      blocked "planned network name has unexpected ownership or subnet: $network_name"
    fi
  else
    foreign_subnets+="$subnets"$'\n'
  fi
done < <(docker network ls --format '{{.Name}}')

for network_name in "${!planned_networks[@]}"; do
  planned="${planned_networks[$network_name]}"
  conflict="$(FOREIGN_SUBNETS="$foreign_subnets" python3 - "$planned" <<'PY'
import ipaddress
import os
import sys

planned = ipaddress.ip_network(sys.argv[1], strict=False)
for value in os.environ.get("FOREIGN_SUBNETS", "").splitlines():
    value = value.strip()
    if not value:
        continue
    try:
        existing = ipaddress.ip_network(value, strict=False)
    except ValueError:
        continue
    if existing.version == planned.version and existing.overlaps(planned):
        print(existing)
        break
PY
)"
  if [[ -n "$conflict" ]]; then
    blocked "planned subnet $planned overlaps existing foreign subnet $conflict"
  elif ! docker network inspect "$network_name" >/dev/null 2>&1; then
    ready "planned network/subnet is available: $network_name ($planned)"
  fi
done

if docker compose --env-file "$ENV_FILE" -f "$ROOT/compose.yaml" config --quiet; then
  ready "Docker Compose configuration renders successfully"
else
  blocked "Docker Compose configuration does not render"
fi

if (( failed )); then
  echo "Preflight found blockers. Nothing was changed and no container was started." >&2
  exit 1
fi
echo "Preflight passed. Nothing was changed and no container was started."
