#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/artifacts"

if ! docker info >/dev/null 2>&1; then
  echo "Docker Engine is not accessible. Add your account to the docker group, log out/in, and retry:" >&2
  echo "  sudo usermod -aG docker \"\$USER\"" >&2
  exit 1
fi

docker build \
  --file "$ROOT/build/Dockerfile" \
  --target export \
  --output "type=local,dest=$ROOT/artifacts" \
  "$ROOT"

find "$ROOT/artifacts" -maxdepth 3 -type f -print
