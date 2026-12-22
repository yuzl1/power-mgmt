#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ -n "${ZIG_BIN:-}" ]]; then
  ZIG="$ZIG_BIN"
elif [[ -x "$ROOT/.tools/zigpy/ziglang/zig" ]]; then
  ZIG="$ROOT/.tools/zigpy/ziglang/zig"
elif [[ -x "$ROOT/.tools/zig/zig" ]]; then
  ZIG="$ROOT/.tools/zig/zig"
elif command -v zig >/dev/null 2>&1; then
  ZIG="$(command -v zig)"
else
  echo "Zig is required for this C compiler wrapper" >&2
  exit 1
fi

ARGS=()
for ARG in "$@"; do
  case "$ARG" in
    --target=arm-unknown-linux-musleabihf|--target=armv7-unknown-linux-musleabihf)
      ARGS+=("--target=arm-linux-musleabihf")
      ;;
    *)
      ARGS+=("$ARG")
      ;;
  esac
done

exec "$ZIG" cc "${ARGS[@]}"
