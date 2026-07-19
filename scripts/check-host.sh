#!/usr/bin/env bash
set -u

failed=0

check_command() {
  if command -v "$1" >/dev/null 2>&1; then
    echo "[ready] $1: $(command -v "$1")"
  else
    echo "[missing] $1"
    failed=1
  fi
}

check_command docker
check_command tar

docker_error="$(docker info 2>&1 >/dev/null || true)"
if docker info >/dev/null 2>&1; then
  echo "[ready] Docker Engine is accessible"
else
  if [[ "${docker_error,,}" == *"permission denied"* ]]; then
    active_groups=" $(id -nG) "
    configured_groups=" $(id -nG "$USER" 2>/dev/null || true) "
    if [[ "$configured_groups" == *" docker "* && "$active_groups" != *" docker "* ]]; then
      echo "[stale] $USER belongs to docker in the account database, but this process does not"
      echo "        Active groups: $(id -nG)"
      echo "        Close every GUI/terminal session and start a fresh login, or run: newgrp docker"
    else
      echo "[blocked] Docker socket permission was denied for $USER"
      echo "          Socket: $(ls -l /var/run/docker.sock 2>/dev/null || echo unavailable)"
    fi
  elif [[ "${docker_error,,}" == *"cannot connect"* || "${docker_error,,}" == *"daemon running"* ]]; then
    echo "[stopped] Docker CLI is installed, but Docker Engine is not reachable"
  else
    echo "[blocked] Docker Engine is not accessible to $USER"
    [[ -n "$docker_error" ]] && echo "          ${docker_error%%$'\n'*}"
  fi
  failed=1
fi

if docker compose version >/dev/null 2>&1; then
  echo "[ready] Docker Compose v2 is available"
else
  echo "[missing] Docker Compose v2 is unavailable"
  failed=1
fi

if [[ -r /dev/kvm && -w /dev/kvm ]]; then
  echo "[ready] /dev/kvm is readable and writable"
else
  echo "[blocked] /dev/kvm is not accessible to $USER"
  failed=1
fi

if (( failed )); then
  echo
  echo "On Ubuntu/Debian, the usual one-time group fix is:"
  echo "  sudo usermod -aG docker,kvm \"\$USER\""
  echo "Then close every WinDocker Studio process and start it from a fresh login session."
  exit 1
fi

echo
echo "This host is ready for WinDocker Studio."
