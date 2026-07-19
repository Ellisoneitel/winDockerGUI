#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export RUSTUP_HOME="$ROOT/toolchains/rustup"
export CARGO_HOME="$ROOT/toolchains/cargo"
export PATH="$CARGO_HOME/bin:$PATH"

if ! command -v cargo >/dev/null 2>&1; then
  echo "The project-local Rust toolchain is absent. Use the Docker test builder instead." >&2
  exit 1
fi

PKG_CONFIG="$ROOT/scripts/fake-pkg-config-for-check.sh" \
  cargo check --manifest-path "$ROOT/src-tauri/Cargo.toml" --features desktop --all-targets
