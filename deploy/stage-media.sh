#!/usr/bin/env bash
set -euo pipefail
umask 027

SOURCE="${1:-}"
DESTINATION="${2:-/srv/windocker-v21-demo/media}"
RESERVE_KIB=$((100 * 1024 * 1024))

if [[ -z "$SOURCE" || ! -d "$SOURCE" || "$DESTINATION" != /* ]]; then
  echo "Usage: $0 SOURCE_DIRECTORY [ABSOLUTE_MEDIA_DIRECTORY]" >&2
  exit 1
fi
mkdir -p "$DESTINATION"
copied=0
while IFS= read -r -d '' source; do
  if [[ -L "$source" || ! -f "$source" ]]; then
    echo "Skipping non-regular media entry: $source" >&2
    continue
  fi
  filename="$(basename "$source")"
  target="$DESTINATION/$filename"
  if [[ -e "$target" ]]; then
    echo "Refusing to overwrite existing media: $target" >&2
    exit 1
  fi
  bytes="$(stat -c %s "$source")"
  free_kib="$(df -Pk "$DESTINATION" | awk 'NR==2 {print $4}')"
  required_kib=$(( (bytes + 1023) / 1024 + RESERVE_KIB ))
  if (( free_kib < required_kib )); then
    echo "Not enough free space to stage $filename while preserving the 100 GB reserve." >&2
    exit 1
  fi
  cp --reflink=auto --preserve=timestamps --no-clobber -- "$source" "$target"
  chmod 0440 "$target"
  echo "Staged $filename"
  copied=$((copied + 1))
done < <(find "$SOURCE" -maxdepth 1 -type f \( -iname '*.iso' -o -iname '*.msix' \) -print0)

if (( copied == 0 )); then
  echo "No .iso or .msix files were found in $SOURCE" >&2
  exit 1
fi
echo "Staged $copied media file(s), preserving their original filenames."
