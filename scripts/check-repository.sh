#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  echo "[blocked] repository safety checks require a Git worktree" >&2
  exit 2
fi

maximum_bytes=$((10 * 1024 * 1024))
failed=0
mapfile -d '' tracked_files < <(git ls-files -z)

for path in "${tracked_files[@]}"; do
  lower_path="${path,,}"
  case "$lower_path" in
    artifacts/*|node_modules/*|dist/*|src-tauri/target/*|toolchains/*)
      echo "[blocked] generated directory is tracked: $path" >&2
      failed=1
      ;;
    instances/*)
      if [[ "$path" != "instances/.gitkeep" ]]; then
        echo "[blocked] runtime instance data is tracked: $path" >&2
        failed=1
      fi
      ;;
    *.iso|*.msix|*.appx|*.appxbundle|*.msi|*.exe|*.dmg|*.ova|*.ovf|*.qcow2|*.vhd|*.vhdx|*.vmdk|*.img|*.raw|*.tar.gz|*.tar.zst|*.partial)
      echo "[blocked] VM media, installer, disk, or snapshot is tracked: $path" >&2
      failed=1
      ;;
    .env|*/.env|.env.*|*/.env.*|credentials.json|*/credentials.json|credentials.env|*/credentials.env|*.pem|*.key|*.p12|*.pfx|.netrc|*/.netrc|.npmrc|*/.npmrc|.pypirc|*/.pypirc)
      if [[ "$lower_path" != ".env.example" && "$lower_path" != */.env.example ]]; then
        echo "[blocked] credential-bearing file is tracked: $path" >&2
        failed=1
      fi
      ;;
  esac

  if [[ -f "$path" ]]; then
    bytes="$(stat -c '%s' "$path")"
    if (( bytes > maximum_bytes )); then
      echo "[blocked] tracked file exceeds 10 MiB: $path ($bytes bytes)" >&2
      failed=1
    fi
  fi
done

secret_pattern='-----BEGIN ([A-Z0-9 ]+ )?PRIVATE KEY-----|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9_]{20,}|sk-(ant-)?[A-Za-z0-9_-]{20,}|xox[baprs]-[A-Za-z0-9-]{20,}'
mapfile -t secret_files < <(
  git grep -I -l -E "$secret_pattern" -- . ':(exclude)scripts/check-repository.sh' 2>/dev/null || true
)
if (( ${#secret_files[@]} > 0 )); then
  for path in "${secret_files[@]}"; do
    echo "[blocked] possible embedded secret in tracked file: $path" >&2
  done
  failed=1
fi

if (( failed )); then
  echo "Repository safety checks failed." >&2
  exit 1
fi

echo "[ready] tracked files contain no VM media, local runtime data, oversized files, credential files, or recognizable secrets"
