#!/usr/bin/env bash
# Cargo check does not link native libraries, but gtk-rs build scripts still query
# pkg-config before Rust type checking begins. This shim is only for the local
# no-link type check on hosts without development headers. Release builds never use it.
set -euo pipefail

for argument in "$@"; do
  case "$argument" in
    --modversion)
      echo "99.0.0"
      exit 0
      ;;
    --variable=*)
      echo "/usr"
      exit 0
      ;;
    --version)
      echo "2.0.0"
      exit 0
      ;;
  esac
done

exit 0
